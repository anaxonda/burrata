# Web and Android command parity

The shared Svelte UI calls Tauri commands. In web and Android (HTTP) mode `src/lib/http-commands*.ts` maps each command to a daemon tool; a command with no mapping fails with `WebCallError: <cmd> is only available in the Burrata desktop app.` This file inventories every UI command that is unmapped, and is regenerated from the explicit `DESKTOP_ONLY_BY_REASON` ledger in `src/lib/http-commands-parity.ts`.

Classes: (a) called when a page or panel opens, (b) user action, (c) desktop-only by nature (window, native dialogs, OS integration, automation hooks, desktop remote plumbing, destructive local-only operations). Class (c) must be absent from web/Android UI; `src/App.integration.test.ts` renders the phone web UI and fails if any ledger command is called while it loads and opens its pages.

## Counts

| Class | Before | After |
|---|---|---|
| (a) page open | 26 | 26 |
| (b) user action | 77 | 44 |
| (c) desktop-only by nature | 70 | 70 |
| Total unmapped | 173 | 140 |

## Closed in this change (33)

`apply_autotag_review`, `apply_portable_playlist_import`, `apply_recognition_review`, `apply_remote_playlist_sync_preview`, `assess_download_candidate`, `catalog_search_verified_playback_links`, `enrich_import_track`, `enrich_search_result`, `get_analysis_status`, `get_autotag_jobs`, `get_autotag_settings`, `get_remote_playlist_sync_preview`, `get_saved_track_detections`, `inspect_youtube_source`, `list_artist_local_assets_page`, `list_release_owned_tracks`, `load_youtube_video_description`, `match_artist_playback_sources`, `prepare_search_result_sources`, `preview_portable_playlist_import`, `refresh_remote_playlist_binding`, `remote_playlist_connection_status`, `remove_library_entity_save`, `request_browser_import`, `retry_autotag`, `review_autotag_candidate`, `save_autotag_settings`, `save_library_album`, `save_library_artist`, `save_library_tracks`, `search_tracks`, `set_disposition`, `set_import_playback_mode`

Mapped through new service tools (`handlers/ui_gaps.rs`, shared logic in `crates/burrata-service/src/ui_gaps.rs`, also used by the desktop commands) or through adapters to existing tools. `poll_radio_station` and the radio page are being fixed separately.

## Remaining

| Command | Class | Ledger reason | Status | Call sites |
|---|---|---|---|---|
| `get_browser_status` | a | desktop playback, capture and live recognition | Call gated by supports(); web shows nothing and raises no error | App.svelte:8985-, App.svelte:9387G |
| `get_cached_stream_analysis` | a | desktop playback, capture and live recognition | Open: no web tool yet | App.svelte:2370- |
| `get_cached_stream_media_analysis` | a | desktop playback, capture and live recognition | Open: no web tool yet | App.svelte:4546- |
| `get_current_youtube_transcript` | a | desktop playback, capture and live recognition | Open: no web tool yet | LyricsPanel.svelte:349- |
| `get_musicbrainz_recording_credits` | a | desktop playback, capture and live recognition | Open: no web tool yet | SearchPanel.svelte:2061-, lib/classical-library.ts:600-, lib/classical-library.ts:623-, lib/classical-library.ts:674- |
| `get_playing_track_detections` | a | desktop playback, capture and live recognition | Open: no web tool yet | App.svelte:1895G |
| `get_radio_history_setting` | a | desktop playback, capture and live recognition | Call gated by supports(); web shows nothing and raises no error | App.svelte:9303- |
| `get_selected_stream_analysis` | a | desktop playback, capture and live recognition | Open: no web tool yet | App.svelte:5371-, App.svelte:7308- |
| `poll_radio_station` | a | desktop playback, capture and live recognition | Android agent (out of scope here) | RadioView.svelte:475- |
| `get_chart` | a | local library and folder management (host paths) | Open: needs host-path-free redesign | App.svelte:5109- |
| `get_directory_browser_sort_availability` | a | local library and folder management (host paths) | Open: needs host-path-free redesign | DirectoryBrowser.svelte:302- |
| `get_release_setup` | a | local library and folder management (host paths) | Call gated by supports(); web shows nothing and raises no error | App.svelte:9293G, ReleaseSetup.svelte:97-, ReleaseSetup.svelte:142- |
| `list_asset_presence_for_paths` | a | local library and folder management (host paths) | Open: needs host-path-free redesign | App.svelte:8151- |
| `list_assets_for_paths` | a | local library and folder management (host paths) | Open: needs host-path-free redesign | App.svelte:5986-, App.svelte:6585- |
| `list_local_album_matches` | a | local library and folder management (host paths) | Open: needs host-path-free redesign | LocalAlbumMatch.svelte:17- |
| `list_snapshots` | a | local library and folder management (host paths) | Open: needs host-path-free redesign | App.svelte:5123-, App.svelte:10016- |
| `list_track_prefix` | a | local library and folder management (host paths) | Open: needs host-path-free redesign | App.svelte:3126- |
| `load_browser_import` | a | local library and folder management (host paths) | Open: needs host-path-free redesign | App.svelte:8595-, App.svelte:8995-, App.svelte:9066- |
| `load_snapshot` | a | local library and folder management (host paths) | Open: needs host-path-free redesign | App.svelte:5128- |
| `local_ownership` | a | local library and folder management (host paths) | Open: needs host-path-free redesign | lib/local-ownership.ts:91- |
| `playlist_watcher_running` | a | local library and folder management (host paths) | Call gated by supports(); web shows nothing and raises no error | App.svelte:9342G, App.svelte:9346G, App.svelte:9933- |
| `read_analysis_cache_record` | a | local library and folder management (host paths) | Open: needs host-path-free redesign | App.svelte:2321-, App.svelte:4700-, App.svelte:4708- |
| `write_analysis_cache_record` | a | local library and folder management (host paths) | Open: needs host-path-free redesign | App.svelte:800-, App.svelte:2322- |
| `get_backup_schedule` | a | not done: a registry tool exists but its request or result shape differs from the app command | Open: no web tool yet | App.svelte:8495- |
| `filter_owned_for_download` | a | not done: no registry tool yet | Open: no web tool yet | lib/local-ownership.ts:132- |
| `get_playback_waveform` | a | not done: no registry tool yet | Open: no web tool yet | App.svelte:4611- |
| `cancel_playing_track_identification` | b | desktop playback, capture and live recognition | Open: no web tool yet | App.svelte:1814G |
| `cancel_selected_stream_analysis` | b | desktop playback, capture and live recognition | Open: no web tool yet | App.svelte:5336-, App.svelte:5367-, App.svelte:7328- |
| `choose_play_anyway_source` | b | desktop playback, capture and live recognition | Open: no web tool yet | App.svelte:2594- |
| `confirm_managed_provider_account` | b | desktop playback, capture and live recognition | Open: no web tool yet | BrowserConnections.svelte:76-, BrowserConnections.svelte:78-, BrowserConnections.svelte:215-, BrowserConnections.svelte:218-, BrowserConnections.svelte:252-, BrowserConnections.svelte:254- |
| `detect_playing_track_segment` | b | desktop playback, capture and live recognition | Open: no web tool yet | App.svelte:1849- |
| `enrich_chapters` | b | desktop playback, capture and live recognition | Open: no web tool yet | App.svelte:11948- |
| `identify_playing_track` | b | desktop playback, capture and live recognition | Open: no web tool yet | App.svelte:2019- |
| `identify_radio_station` | b | desktop playback, capture and live recognition | Open: no web tool yet | App.svelte:1971-, RadioView.svelte:521- |
| `redownload_legacy_chapters` | b | desktop playback, capture and live recognition | Open: no web tool yet | App.svelte:8852- |
| `register_chapter_track` | b | desktop playback, capture and live recognition | Open: no web tool yet | App.svelte:1216G, App.svelte:1230G, App.svelte:1245G |
| `set_loudness_settings` | b | desktop playback, capture and live recognition | Open: no web tool yet | LoudnessSettings.svelte:26-, LoudnessSettings.svelte:36- |
| `set_playing_track_detection_enabled` | b | desktop playback, capture and live recognition | Open: no web tool yet | App.svelte:1897G, App.svelte:1922G |
| `set_radio_history_setting` | b | desktop playback, capture and live recognition | Open: no web tool yet | App.svelte:10978- |
| `set_radio_recognition` | b | desktop playback, capture and live recognition | Open: no web tool yet | ReleaseSetup.svelte:132- |
| `start_managed_provider_background` | b | desktop playback, capture and live recognition | Open: no web tool yet | BrowserConnections.svelte:73-, BrowserConnections.svelte:180-, BrowserConnections.svelte:255- |
| `start_managed_provider_login` | b | desktop playback, capture and live recognition | Open: no web tool yet | BrowserConnections.svelte:112-, BrowserConnections.svelte:168-, BrowserConnections.svelte:216-, BrowserConnections.svelte:251-, BrowserConnections.svelte:253- |
| `start_selected_stream_analysis` | b | desktop playback, capture and live recognition | Open: no web tool yet | App.svelte:7303- |
| `start_stream_media_analysis` | b | desktop playback, capture and live recognition | Open: no web tool yet | App.svelte:5362- |
| `stop_managed_provider_session` | b | desktop playback, capture and live recognition | Open: no web tool yet | BrowserConnections.svelte:72-, BrowserConnections.svelte:260- |
| `cancel_directory_browser_sort_availability` | b | local library and folder management (host paths) | Open: needs host-path-free redesign | DirectoryBrowser.svelte:274-, DirectoryBrowser.svelte:288-, DirectoryBrowser.svelte:298-, DirectoryBrowser.svelte:489- |
| `cancel_organize_downloads` | b | local library and folder management (host paths) | Open: needs host-path-free redesign | App.svelte:11130G |
| `check_downloads_page` | b | local library and folder management (host paths) | Open: needs host-path-free redesign | App.svelte:8754G, App.svelte:8764- |
| `complete_release_setup` | b | local library and folder management (host paths) | Open: needs host-path-free redesign | ReleaseSetup.svelte:122- |
| `get_organize_downloads` | b | local library and folder management (host paths) | Open: needs host-path-free redesign | App.svelte:11129G |
| `preview_organize_downloads` | b | local library and folder management (host paths) | Open: needs host-path-free redesign | App.svelte:11127G |
| `preview_unsorted_library_entries` | b | local library and folder management (host paths) | Open: needs host-path-free redesign | LibraryCleanup.svelte:62- |
| `remove_unsorted_library_entries` | b | local library and folder management (host paths) | Open: needs host-path-free redesign | LibraryCleanup.svelte:101- |
| `set_local_album_match` | b | local library and folder management (host paths) | Open: needs host-path-free redesign | LocalAlbumMatch.svelte:24- |
| `start_directory_browser_sort_availability` | b | local library and folder management (host paths) | Open: needs host-path-free redesign | DirectoryBrowser.svelte:282-, DirectoryBrowser.svelte:357G |
| `start_organize_downloads` | b | local library and folder management (host paths) | Open: needs host-path-free redesign | App.svelte:11128G |
| `apply_collection_import` | b | not done: a registry tool exists but its request or result shape differs from the app command | Open: no web tool yet | App.svelte:9126- |
| `apply_selected_asset_analysis` | b | not done: a registry tool exists but its request or result shape differs from the app command | Open: no web tool yet | App.svelte:7352- |
| `apply_selected_stream_analysis` | b | not done: a registry tool exists but its request or result shape differs from the app command | Open: no web tool yet | App.svelte:7352- |
| `enqueue_download` | b | not done: a registry tool exists but its request or result shape differs from the app command | Open: no web tool yet | App.svelte:7746G, App.svelte:8020-, lib/server-downloads.ts:138- |
| `preview_backup_restore` | b | not done: a registry tool exists but its request or result shape differs from the app command | Open: no web tool yet | App.svelte:8477G |
| `set_backup_schedule` | b | not done: a registry tool exists but its request or result shape differs from the app command | Open: no web tool yet | App.svelte:8500- |
| `update_track` | b | not done: a registry tool exists but its request or result shape differs from the app command | Open: no web tool yet | App.svelte:6983-, App.svelte:7383-, App.svelte:7398-, App.svelte:11791- |
| `connect_remote_playlist_provider` | b | not done: no registry tool yet | Open: no web tool yet | BrowserConnections.svelte:104- |
| `disconnect_remote_playlist_provider` | b | not done: no registry tool yet | Open: no web tool yet | BrowserConnections.svelte:124- |
| `find_soulseek_album_candidates` | b | not done: no registry tool yet | Open: no web tool yet | App.svelte:7952- |
| `import_onetagger_discogs` | b | not done: no registry tool yet | Open: no web tool yet | ConnectionsSetup.svelte:115- |
| `merge_recordings` | b | not done: no registry tool yet | Open: no web tool yet | App.svelte:7443- |
| `preview_import_tracks` | b | not done: no registry tool yet | Open: no web tool yet | ImportSources.svelte:235- |
| `search_remote_playlists` | b | not done: no registry tool yet | Open: no web tool yet | RemotePlaylists.svelte:365- |
| `remote_audio_control` | c | desktop remote mode plumbing (a browser is already a remote client) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | lib/native-audio.ts:355- |
| `remote_audio_load` | c | desktop remote mode plumbing (a browser is already a remote client) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | lib/native-audio.ts:179- |
| `remote_audio_preload` | c | desktop remote mode plumbing (a browser is already a remote client) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | lib/native-audio.ts:205- |
| `remote_events_close` | c | desktop remote mode plumbing (a browser is already a remote client) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | lib/remote-server.ts:97- |
| `remote_events_open` | c | desktop remote mode plumbing (a browser is already a remote client) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | lib/remote-server.ts:77- |
| `remote_forget` | c | desktop remote mode plumbing (a browser is already a remote client) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | RemoteServerSettings.svelte:113- |
| `remote_http` | c | desktop remote mode plumbing (a browser is already a remote client) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | lib/remote-server.ts:31-, lib/remote-server.ts:40- |
| `remote_pair` | c | desktop remote mode plumbing (a browser is already a remote client) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | RemoteServerSettings.svelte:84- |
| `remote_parse_pairing` | c | desktop remote mode plumbing (a browser is already a remote client) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | RemoteServerSettings.svelte:48- |
| `remote_probe_fingerprint` | c | desktop remote mode plumbing (a browser is already a remote client) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | RemoteServerSettings.svelte:63- |
| `remote_proxy_base` | c | desktop remote mode plumbing (a browser is already a remote client) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | lib/remote-server.ts:146- |
| `remote_set_enabled` | c | desktop remote mode plumbing (a browser is already a remote client) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | RemoteServerSettings.svelte:98-, RemoteUnavailable.svelte:12-, main.ts:104- |
| `remote_status` | c | desktop remote mode plumbing (a browser is already a remote client) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | RemoteServerSettings.svelte:23-, main.ts:93- |
| `ack_backup_frontend_preferences` | c | destructive or local-only (the server refuses them from the network) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:8365- |
| `ack_backup_playback_restore` | c | destructive or local-only (the server refuses them from the network) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:8349- |
| `ack_factory_reset` | c | destructive or local-only (the server refuses them from the network) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | main.ts:131- |
| `apply_backup_settings` | c | destructive or local-only (the server refuses them from the network) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:8514- |
| `clear_playback_history` | c | destructive or local-only (the server refuses them from the network) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:11225- |
| `factory_reset` | c | destructive or local-only (the server refuses them from the network) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:11104G |
| `get_backup_frontend_preferences` | c | destructive or local-only (the server refuses them from the network) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:8360-, lib/backup-startup-reads.ts:11- |
| `get_backup_playback_restore` | c | destructive or local-only (the server refuses them from the network) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | lib/backup-startup-reads.ts:9- |
| `get_factory_reset_status` | c | destructive or local-only (the server refuses them from the network) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | main.ts:126- |
| `get_restore_work_policy` | c | destructive or local-only (the server refuses them from the network) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:850-, RestoreWorkReview.svelte:75- |
| `preview_restored_playlist_sync` | c | destructive or local-only (the server refuses them from the network) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | RestoredPlaylistSyncSettings.svelte:24- |
| `reset_application_settings` | c | destructive or local-only (the server refuses them from the network) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:9159- |
| `restore_backup` | c | destructive or local-only (the server refuses them from the network) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:8485- |
| `resume_reviewed_restored_playlist_sync` | c | destructive or local-only (the server refuses them from the network) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | RestoredPlaylistSyncSettings.svelte:46- |
| `review_restored_automatic_work` | c | destructive or local-only (the server refuses them from the network) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | RestoreWorkReview.svelte:89- |
| `set_network_share` | c | destructive or local-only (the server refuses them from the network) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | NetworkShareSettings.svelte:64-, ShareIndicator.svelte:103-, ShareQrView.svelte:87- |
| `submit_backup_checkpoint` | c | destructive or local-only (the server refuses them from the network) | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:9370- |
| `apply_local_audio_import` | c | native file or folder dialogs | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | ImportSources.svelte:380- |
| `choose_backup_restore_root` | c | native file or folder dialogs | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:8491- |
| `choose_backup_schedule_destination` | c | native file or folder dialogs | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:8501- |
| `choose_directory_browser_root` | c | native file or folder dialogs | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | DirectoryBrowser.svelte:220G, DirectoryBrowser.svelte:221G, DirectoryBrowser.svelte:239G, DirectoryBrowser.svelte:240G, FolderTree.svelte:157G, FolderTree.svelte:158G |
| `choose_music_directory` | c | native file or folder dialogs | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:9139-, App.svelte:11110G, ReleaseSetup.svelte:114G |
| `export_backup_settings` | c | native file or folder dialogs | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:8503- |
| `export_playback_diagnostics` | c | native file or folder dialogs | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | PlaybackDiagnosticsSettings.svelte:62- |
| `import_local_file` | c | native file or folder dialogs | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:8939- |
| `import_local_playlist` | c | native file or folder dialogs | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | LocalPlaylistFiles.svelte:82- |
| `inspect_backup` | c | native file or folder dialogs | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:8474G |
| `inspect_backup_settings` | c | native file or folder dialogs | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:8505- |
| `pick_directory` | c | native file or folder dialogs | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:6081-, App.svelte:6087-, App.svelte:11113G |
| `pick_import_audio_sources` | c | native file or folder dialogs | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:6003-, App.svelte:10656G, ImportSources.svelte:339-, ImportSources.svelte:393G |
| `preview_local_audio_import` | c | native file or folder dialogs | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | ImportSources.svelte:341- |
| `read_cached_artwork_display` | c | native file or folder dialogs | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:4218- |
| `save_current_track_lyrics_to_file` | c | native file or folder dialogs | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:12067-, App.svelte:12086- |
| `scan_local_playlists` | c | native file or folder dialogs | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | LocalPlaylistFiles.svelte:56- |
| `consume_import_drop` | c | operating system integration | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:8572-, ImportSources.svelte:308- |
| `create_youtube_handoff_pairing_code` | c | operating system integration | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | BrowserConnections.svelte:89- |
| `get_mpv_status` | c | operating system integration | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:1951G |
| `migrate_native_playback` | c | operating system integration | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | lib/playback-engine-migration.ts:43-, lib/playback-engine-migration.ts:64- |
| `open_in_file_manager` | c | operating system integration | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:11267G, App.svelte:11270G, App.svelte:11620G, App.svelte:11623G, App.svelte:12008-, PlayingInfo.svelte:567G |
| `open_in_mpv` | c | operating system integration | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:2053- |
| `register_browser_host` | c | operating system integration | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | ReleaseSetup.svelte:141- |
| `seed_subsonic` | c | operating system integration | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | SubsonicSettings.svelte:66-, SubsonicSettings.svelte:67- |
| `set_now_playing_fullscreen` | c | operating system integration | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:1583G, App.svelte:1584G |
| `take_launch_spotify_link` | c | operating system integration | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:9426- |
| `unregister_browser_host` | c | operating system integration | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | ReleaseSetup.svelte:141- |
| `automation_identify_complete` | c | test and automation hooks of the desktop app | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:5792- |
| `automation_layout_complete` | c | test and automation hooks of the desktop app | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:9540-, App.svelte:9850-, App.svelte:9855-, App.svelte:9865-, App.svelte:9870-, App.svelte:9881-, App.svelte:9899- |
| `automation_playback_complete` | c | test and automation hooks of the desktop app | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:5912- |
| `automation_playback_state` | c | test and automation hooks of the desktop app | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:5810G, App.svelte:5814- |
| `automation_player_panel_complete` | c | test and automation hooks of the desktop app | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:9924- |
| `automation_queued_playback_update` | c | test and automation hooks of the desktop app | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:2930- |
| `automation_search_controls_complete` | c | test and automation hooks of the desktop app | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:9474- |
| `automation_search_ui_complete` | c | test and automation hooks of the desktop app | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:1663- |
| `automation_ui_navigation_complete` | c | test and automation hooks of the desktop app | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:9829-, App.svelte:9833- |
| `get_automation_status` | c | test and automation hooks of the desktop app | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:9934- |
| `set_automation_frontend_ready` | c | test and automation hooks of the desktop app | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:9264-, App.svelte:10066G |
| `set_automation_permissions` | c | test and automation hooks of the desktop app | Hidden or never reached in web/Android (supports() gate or desktop-only event); covered by the render test | App.svelte:5915- |

Call sites end in `G` when a `desktop()`/`supports()` guard is within six lines above, `-` otherwise.

## Not done and why

- `update_track`: the app sends the whole edited track; the tool takes a field diff against the editor snapshot.
- `get_chart`, `list_snapshots`, `load_snapshot`: chart pages fetch caller-supplied URLs; needs an allow-list review before exposing to remote callers.
- `local_ownership`, `filter_owned_for_download`, `list_assets_for_paths`, `list_asset_presence_for_paths`: keyed on host file paths a remote client never has.
- Account connect/disconnect, managed provider sessions, stream and media analysis: host browser or live playback state.


## Current state (refresh at claude-web-gaps)

The vitest "one path" count (`npm test -- http-commands`) reports: UI commands 407, reaching a shared tool 285, desktop-only by nature 76, open 41. Earlier in this branch: 173 unmapped, then 70 open.

Closed since the table above: charts and snapshots (`get_chart`, `list_snapshots`, `load_snapshot`), analysis cache reads and writes, MusicBrainz recording credits, `list_track_prefix`, ownership (`local_ownership`, `filter_owned_for_download`, now in `crates/burrata-service/src/ownership.rs` with the desktop commands as wrappers), radio recognition and history settings (`get_release_setup`, `complete_release_setup`, `set_radio_recognition`, `get/set_radio_history_setting`), `poll_radio_station`, `identify_radio_station`, and the second agent's `update_track`, backup schedule and `enqueue_download`.

Reclassified as desktop-only by nature: the four managed-provider sign-in commands (the window opens on the machine running Burrata) and `list_assets_for_paths` and `list_asset_presence_for_paths` (they take file paths a web client never holds).

Open (41): cancel_playing_track_identification, cancel_selected_stream_analysis, choose_play_anyway_source, detect_playing_track_segment, enrich_chapters, get_browser_status, get_cached_stream_analysis, get_cached_stream_media_analysis, get_current_youtube_transcript, get_playing_track_detections, get_selected_stream_analysis, identify_playing_track, redownload_legacy_chapters, register_chapter_track, set_loudness_settings, set_playing_track_detection_enabled, start_selected_stream_analysis, start_stream_media_analysis, cancel_directory_browser_sort_availability, cancel_organize_downloads, check_downloads_page, get_directory_browser_sort_availability, get_organize_downloads, list_local_album_matches, load_browser_import, playlist_watcher_running, preview_organize_downloads, preview_unsorted_library_entries, remove_unsorted_library_entries, set_local_album_match, start_directory_browser_sort_availability, start_organize_downloads, apply_selected_asset_analysis, apply_selected_stream_analysis, connect_remote_playlist_provider, disconnect_remote_playlist_provider, find_soulseek_album_candidates, get_playback_waveform, import_onetagger_discogs, merge_recordings, preview_import_tracks.

Radio recognition on Android: recognition runs through the shared `poll_radio_station` / `identify_radio_station` tools and the shared stream capture (HLS included). The recognizer itself is the external `songrec` program found through `tools::executable`; nothing in `android-shell/` or the Android scripts bundles or builds it, so on a phone it reports "not installed" (`recognizerAvailable: false` in `get_release_setup`, shown in Settings). It needs either an Android arm64 build of the songrec CLI bundled with the app or a pure-Rust fingerprint path; neither exists yet.

## Current state (latest refresh)

Counts from `scripts/dev/one-path-summary.py` (generated in `docs/one-path.md`): 407 UI commands, 299 reaching a shared tool, 78 desktop-only by nature, 13 browser-local or empty, and 17 open. Newly closed since the section above: `enrich_chapters`, `register_chapter_track`, `list_local_album_matches`, `set_local_album_match`, `find_soulseek_album_candidates`, `merge_recordings`, `get_playback_waveform`, `get_cached_stream_analysis`, `get_cached_stream_media_analysis`, `start_stream_media_analysis`, `detect_playing_track_segment`, and `apply_selected_asset_analysis` / `apply_selected_stream_analysis` (mapped onto `apply_selected_analysis`).

Behaviour that depends on the host: `get_playback_waveform` answers null, `get_cached_stream_analysis` and `get_cached_stream_media_analysis` answer null, and `start_stream_media_analysis` and `detect_playing_track_segment` answer "needs the audio engine on this host" when the host has no native engine of its own. A browser that plays the audio itself therefore gets a clear message, not a silent failure. The desktop keeps its web view fast path for detection and stream analysis.

Local album folders are shown by name only over HTTP; the desktop command keeps the full paths. The web smoke now runs on every linux_only dispatch.

Still open in this area: `detect_playing_track_segment` for browsers that play the audio themselves needs the browser to send captured audio (not designed); desktop commands that return track rows (`get_artist_tracks`, `browse_remote_album_tracks`, `get_artist_top_tracks`, `load_snapshot`, `list_snapshots`, `search_source`, `get_radio_song_track`, track lists and details) keep their own copy until the caller-visibility context lands.

## Media servers (Jellyfin and Subsonic/Navidrome)

`browse_jellyfin`, `refresh_jellyfin`, `browse_subsonic` and `refresh_subsonic` are shared tools (handlers/server_library.rs over the `ServerLibraryHost` the app implements) and are mapped over HTTP, so the Subsonic and Jellyfin library pages load on web and Android when the daemon is the app's own. `discover_music` and `search --source` accept `jellyfin`, `subsonic` and `navidrome` (tracks only). `play_tracks`, `queue_tracks` and the queued play path resolve an unsaved `jellyfin:` or `subsonic:` id of the connected server (cached snapshot first, then the server) and save it. Browse is not guest-allowed (server-private catalog). Still desktop-only: connect, disconnect, status, preferences and artwork for both servers (settings, second implementer); the daemon now owns the Subsonic and Jellyfin sessions itself (shared `media_server` service, credentials in its credential store), so the Android and server daemons support these tools without the desktop app.
