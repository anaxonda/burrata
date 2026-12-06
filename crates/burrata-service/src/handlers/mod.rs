//! Tool handlers moved out of the app's `AutomationService::execute`, one
//! module per group. Each group owns a list of names and a `call` that holds
//! the original match arms verbatim (same JSON, errors and ordering).
use crate::{BoxFuture, CommandError, ServiceCtx};
use serde_json::Value;

mod artists;
mod discovery;
mod downloads;
mod history;
mod library;
mod radio;
mod settings;

type Call =
    for<'a> fn(&'a ServiceCtx, &'a str, Value) -> BoxFuture<'a, Result<Value, CommandError>>;

const GROUPS: &[(&[&str], Call)] = &[
    (library::NAMES, library::call),
    (history::NAMES, history::call),
    (artists::NAMES, artists::call),
    (downloads::NAMES, downloads::call),
    (discovery::NAMES, discovery::call),
    (radio::NAMES, radio::call),
    (settings::NAMES, settings::call),
];

/// Whether `name` has been migrated to a service handler.
pub fn handles(name: &str) -> bool {
    GROUPS.iter().any(|(names, _)| names.contains(&name))
}

/// Every migrated tool name, in group order.
pub fn migrated_names() -> impl Iterator<Item = &'static str> {
    GROUPS.iter().flat_map(|(names, _)| names.iter().copied())
}

/// Run a migrated tool. Callers check [`handles`] first.
pub async fn call(ctx: &ServiceCtx, name: &str, arguments: Value) -> Result<Value, CommandError> {
    match GROUPS.iter().find(|(names, _)| names.contains(&name)) {
        Some((_, call)) => call(ctx, name, arguments).await,
        None => Err(CommandError::new(
            crate::ErrorCode::UnknownTool,
            format!("Unknown tool: {name}"),
        )),
    }
}

/// Tools still implemented by the app's `AutomationService::execute`. Shrinks
/// as groups migrate; the test below keeps it equal to registry minus migrated.
pub const APP_SIDE_NAMES: &[&str] = &[
    "preview_collection_import",
    "preview_browser_snapshot",
    "apply_collection_import",
    "request_browser_import",
    "retry_import_failures",
    "enrich_import_track",
    "set_import_playback_mode",
    "get_managed_provider_session_status",
    "search_ui",
    "inspect_search_ui",
    "inspect_search_cards",
    "open_search_card",
    "set_search_continuation",
    "play_search_result",
    "interact_queue_ui",
    "set_player_panel",
    "navigate_ui",
    "download_loaded_catalog_release_album",
    "get_catalog_release_download_status",
    "download_loaded_local_playlist",
    "get_local_playlist_download_status",
    "start_managed_provider_login",
    "preview_verification_playlist_intent",
    "apply_verification_playlist_intent",
    "create_verification_playlist",
    "confirm_managed_provider_account",
    "return_youtube_login_to_music",
    "start_managed_provider_background",
    "stop_managed_provider_session",
    "get_automation_audit",
    "wait_for",
    "get_capabilities",
    "get_app_status",
    "capture_main_ui",
    "inspect_playback_layout",
    "inspect_native_output",
    "get_live_bpm",
    "resize_app_window",
    "get_song_radio",
    "resolve_any",
    "preview_artist_links",
    "poll_music_search",
    "inspect_source_chapters",
    "get_autotag_status",
    "retry_autotag",
    "repair_download_source_tags",
    "review_autotag_candidate",
    "apply_autotag_review",
    "play_chapter",
    "inspect_spotify_artist_page",
    "inspect_spotify_profile_page",
    "inspect_youtube_library_page",
    "inspect_youtube_playlist_page",
    "browse_remote_artist_tracks",
    "browse_youtube_channel_videos",
    "list_remote_playlists",
    "get_remote_playlist",
    "get_remote_track",
    "prepare_bandcamp_playback_source",
    "prepare_playback_catalog_identity",
    "prepare_spotify_recording_crosswalk",
    "get_remote_artist",
    "get_remote_album_tracks",
    "repair_spotify_durations_public",
    "cancel_public_spotify_duration_repair",
    "public_spotify_duration_repair_running",
    "import_remote_playlists",
    "get_remote_playlist_import_job",
    "cancel_remote_playlist_import",
    "refresh_remote_playlist",
    "search_remote_playlist_writeback_candidates",
    "get_playlist_sync_preview",
    "apply_playlist_sync_preview",
    "set_preferred_track_file",
    "choose_play_anyway_source",
    "clear_user_chosen_playback_source",
    "get_playlist_enrichment_status",
    "set_playlist_enrichment_enabled",
    "play_radio_station",
    "identify_playing_track",
    "cancel_playing_track_identification",
    "play_tracks_queued",
    "get_playback_operation",
    "cancel_playback_operation",
    "playback_state",
    "play_tracks",
    "pause_playback",
    "resume_playback",
    "queue_tracks",
    "restore_queue",
    "snapshot_queue",
    "restore_queue_snapshot",
    "seek_playback",
    "set_volume",
    "create_playlist",
    "add_tracks_to_playlist",
    "get_playback_diagnostics_status",
    "explain_playback_failure",
    "list_recent_failures",
    "get_playback_diagnostics_report",
    "get_youtube_support_status",
    "check_youtube_support_update",
    "update_youtube_support",
    "create_track_bookmark",
    "clear_playback_diagnostics",
    "export_mixxx_playlist",
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn migrated_and_app_side_names_partition_the_registry() {
        let registry: BTreeSet<&str> = crate::catalog::registry()
            .list()
            .iter()
            .map(|spec| spec.name.as_str())
            .collect();
        let migrated: Vec<&str> = migrated_names().collect();
        let migrated_set: BTreeSet<&str> = migrated.iter().copied().collect();
        let app_side: BTreeSet<&str> = APP_SIDE_NAMES.iter().copied().collect();
        assert_eq!(
            migrated.len(),
            migrated_set.len(),
            "duplicate migrated name"
        );
        assert_eq!(
            APP_SIDE_NAMES.len(),
            app_side.len(),
            "duplicate app-side name"
        );
        assert!(
            migrated_set.is_disjoint(&app_side),
            "name is both migrated and app-side"
        );
        let union: BTreeSet<&str> = migrated_set.union(&app_side).copied().collect();
        assert_eq!(union, registry);
    }
}
