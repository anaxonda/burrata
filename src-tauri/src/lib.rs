#![recursion_limit = "256"]

// Tauri embeds its manifest in binaries, but not the library unit-test runner.
// Use the same generated resource so Windows selects Common Controls v6 before
// resolving TaskDialogIndirect. This does not affect production library builds.
#[cfg(all(test, target_os = "windows", target_env = "msvc"))]
#[link(name = "resource", kind = "static", modifiers = "-bundle")]
extern "C" {}

mod acoustid_verification;
pub mod acquisition;
mod album_excerpt_audio;
mod album_navigation;
pub mod analysis;
pub mod analysis_selection;
pub mod analysis_stream_selection;
mod artist_alias_discovery;
mod artist_alias_lookup;
mod artist_credit_aliases;
pub mod artists;
mod artwork_cache;
mod artwork_display;
mod artwork_protocol_trace;
mod artwork_resource_probe;
pub mod automation;
mod automation_resolve;
pub mod autotag;
mod background_work_policy;
pub mod backup;
pub mod backup_archive;
pub mod backup_auxiliary;
pub(crate) mod backup_frontend_preferences;
pub mod backup_manager;
pub mod backup_staging;
pub mod backup_state;
pub mod bandcamp;
mod bandcamp_artist_catalog;
mod bandcamp_artist_http;
mod bandcamp_artist_listing;
mod bandcamp_fallback;
pub mod browser_bridge;
mod catalog_artist_corroboration;
mod catalog_artist_crosswalk;
mod catalog_artist_navigation;
mod change_feed;
mod classical_movement_title;
mod collection_imports;
pub mod collection_sources;
mod compilation_excerpt;
pub mod connections;
pub mod diagnostic_metrics;
mod directory_browser;
pub mod discogs_duration_orchestration;
mod discogs_release_lexical_aliases;
pub mod discovery;
mod download_verification;
pub mod external_player;
mod factory_reset;
mod graceful_exit;
mod import_drop;
mod import_metadata;
pub mod imports;
pub mod install_integration;
mod isrc_crosswalk;
mod jellyfin_client;
mod legacy_chapter_playlist;
mod legacy_discogs_credit;
pub mod library_files;
mod lidarr_metadata;
#[cfg(target_os = "linux")]
pub mod linux_webview_output;
pub(crate) mod live_analysis_gate;
pub mod live_bpm;
pub mod live_key;
pub mod local_audio;
mod local_lyrics;
pub mod loudness;
pub mod loudness_analysis;
pub mod loudness_manager;
pub mod lyrics;
mod lyrics_aliases;
pub(crate) mod lyrics_autoplay_metadata;
mod lyrics_discovery;
pub mod lyrics_translation;
mod main_ui_capture;
pub mod managed_provider_session;
mod managed_slskd_settings;
pub mod matching;
pub mod media;
mod media_context_lookup;
pub mod metadata;
pub mod metadata_normalization;
pub mod models;
pub mod monochrome;
pub(crate) mod monochrome_playback;
pub mod monochrome_resolver;
#[cfg(target_os = "linux")]
pub mod mpris;
mod musicbrainz_apple_disc;
pub mod native_output;
mod native_session_migration;
pub mod observed_analysis;
mod opus_decoder_capability;
#[cfg(feature = "experimental-opus")]
mod opus_experiment;
mod ownership;
pub mod pcm_tap;
pub mod playback;
pub mod playback_diagnostics;
mod playback_diagnostics_context;
pub mod playback_failure;
pub mod playback_history;
mod playback_policy;
pub mod playback_radio;
pub mod playback_sources;
pub mod playing_track_detections;
mod playing_track_identification;
mod playlist_enrichment;
pub mod playlist_files;
pub mod playlist_hierarchy;
mod playlist_incremental;
pub mod playlist_mirror_options;
pub mod playlist_preferences;
pub mod playlist_sync;
pub mod playlist_watch;
pub mod portable_playlist;
pub mod provider_read_requests;
pub mod providers;
mod queued_playback;
pub mod radio;
mod recognition_input;
pub mod recording_filename;
pub mod recording_identity;
pub mod recording_match;
mod recording_match_aliases;
mod recording_match_context;
#[cfg(test)]
mod recording_match_corpus;
mod recording_timing_identity;
mod recording_verification;
mod recovery_mode;
#[cfg(all(target_os = "linux", feature = "recovery-package-qualification"))]
mod recovery_package_trace;
#[cfg(target_os = "linux")]
mod recovery_supervisor_linux;
#[cfg(target_os = "linux")]
mod recovery_witness_linux;
pub mod remote_playlists;
pub mod restore_work_policy;
pub(crate) mod search_plan;
mod search_result_preparation;
mod shutdown_signal;
pub mod sidebar_layout;
pub mod slskd;
pub mod source_fallback;
mod source_preparation;
mod spotify_catalog_identity;
mod spotify_mb_crosswalk;
mod staged_recognition;
mod startup_phases;
pub mod storage;
pub mod stream_analysis;
mod subsonic;
mod subsonic_cache;
mod subsonic_client;
mod subsonic_login;
pub mod system_media;
pub mod tools;
pub mod track_sort_sql;
pub mod track_sort_text;
mod traxsource_duration_proof;
mod verification_staging;
pub mod waveform_analysis;
mod webview_audio_transcode;
mod webview_audio_transport;
pub mod webview_identification;
pub mod webview_live_bpm;
pub mod webview_radio_pcm;
pub mod youtube_channel;
mod youtube_direct_experiment;
mod youtube_download_recovery;
pub mod youtube_music;
pub(crate) mod youtube_recording_metadata;
pub mod youtube_support;
mod youtube_transcript;
mod youtube_web_search;
use acquisition::{AcquisitionManager, AcquisitionProvider};
use models::*;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
pub use storage::Store;
use tauri::{Emitter, Manager, State};
type Result<T> = std::result::Result<T, String>;

fn release_resource_root(app: &tauri::AppHandle) -> Result<PathBuf> {
    let root = app.path().resource_dir().map_err(|e| e.to_string())?;
    Ok(if root.join("resources").is_dir() {
        root.join("resources")
    } else {
        root
    })
}
#[tauri::command]
async fn get_release_setup(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<serde_json::Value> {
    let store = state.store.clone();
    // Filesystem/tool discovery must not block Tauri's UI thread during navigation.
    tokio::task::spawn_blocking(move || release_setup_snapshot(&app, &store))
        .await
        .map_err(|error| error.to_string())?
}

fn release_setup_snapshot(app: &tauri::AppHandle, store: &Store) -> Result<serde_json::Value> {
    let settings = store.settings()?;
    let paths = [
        ("yt-dlp", settings.yt_dlp_path.as_str()),
        ("ffmpeg", settings.ffmpeg_path.as_str()),
        ("ffprobe", settings.ffprobe_path.as_str()),
        ("node", settings.js_runtime_path.as_str()),
    ]
    .map(|(name, configured)| {
        let path = tools::executable(configured, name);
        let origin = if configured.starts_with("system:") {
            "system"
        } else if Path::new(configured).is_absolute() {
            "custom"
        } else if tools::bundled_executable(name).as_ref() == Some(&path) {
            "bundled"
        } else {
            "system"
        };
        serde_json::json!({"name":name,"path":path,"origin":origin})
    });
    let mcp = tools::bundled_executable("burrata-mcp").unwrap_or(
        release_resource_root(app)?
            .join("tools")
            .join(tools::target_triple())
            .join(if cfg!(windows) {
                "burrata-mcp.exe"
            } else {
                "burrata-mcp"
            }),
    );
    Ok(serde_json::json!({
        "minimumProfileReader": store.minimum_profile_reader()?,
        "setupComplete": store.get_json_preference("releaseSetupComplete.v1")?.unwrap_or(serde_json::json!(false)),
        "musicDirectory": settings.music_directory,
        "radioRecognition": store.get_json_preference("radioRecognitionEnabled.v1")?.unwrap_or(serde_json::json!(true)),
        "mcpCommand": [mcp],
        "browser": install_integration::status(),
        "toolPaths": paths,
        "usesManagedYtDlp": acquisition::uses_managed_ytdlp(&settings.yt_dlp_path),
    }))
}
#[tauri::command]
fn complete_release_setup(state: State<'_, AppState>, radio_recognition: bool) -> Result<()> {
    state.store.set_json_preference(
        "radioRecognitionEnabled.v1",
        &serde_json::json!(radio_recognition),
    )?;
    state
        .store
        .set_json_preference("releaseSetupComplete.v1", &serde_json::json!(true))
}
#[tauri::command]
async fn get_radio_recognition(state: State<'_, AppState>) -> Result<bool> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        Ok(store
            .get_json_preference("radioRecognitionEnabled.v1")?
            .and_then(|value| value.as_bool())
            .unwrap_or(true))
    })
    .await
    .map_err(|error| error.to_string())?
}
#[tauri::command]
fn set_radio_recognition(state: State<'_, AppState>, enabled: bool) -> Result<()> {
    state
        .store
        .set_json_preference("radioRecognitionEnabled.v1", &serde_json::json!(enabled))
}
#[tauri::command]
async fn check_library_files(
    state: State<'_, AppState>,
) -> Result<library_files::LibraryFilesCheckReport> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        let settings = store.settings()?;
        library_files::check_library_files_for_store(&store, &settings)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn pick_directory(app: tauri::AppHandle, title: Option<String>) -> Result<Option<String>> {
    use tauri_plugin_dialog::DialogExt;
    let picker = app.clone();
    let heading = title
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("Choose folder")
        .to_owned();
    let picked = tauri::async_runtime::spawn_blocking(move || {
        picker
            .dialog()
            .file()
            .set_title(&heading)
            .blocking_pick_folder()
    })
    .await
    .map_err(|error| error.to_string())?;
    let Some(picked) = picked else {
        return Ok(None);
    };
    let path = picked.into_path().map_err(|error| error.to_string())?;
    let directory = path
        .to_str()
        .ok_or("Folder path is not valid UTF-8")?
        .to_owned();
    Ok(Some(directory))
}

#[tauri::command]
async fn preview_relocate_assets(
    state: State<'_, AppState>,
    old_root: String,
    new_root: String,
) -> Result<library_files::RelocateAssetsPreview> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        library_files::preview_relocate_assets(&store, &old_root, &new_root)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn relocate_assets(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    old_root: String,
    new_root: String,
    asset_ids: Option<Vec<String>>,
) -> Result<library_files::RelocateAssetsResult> {
    let store = state.store.clone();
    let app_for_emit = app.clone();
    tokio::task::spawn_blocking(move || {
        let result = library_files::apply_relocate_assets(
            &store,
            &old_root,
            &new_root,
            asset_ids.as_deref(),
        )?;
        for path in &result.updated_paths {
            app_for_emit
                .asset_protocol_scope()
                .allow_file(path)
                .map_err(|error| error.to_string())?;
        }
        let _ = app_for_emit.emit("asset-facts-updated", "");
        let _ = app_for_emit.emit("sort-availability-updated", ());
        Ok(result)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn undo_relocate_assets(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<library_files::UndoRelocateAssetsResult> {
    let store = state.store.clone();
    let app_for_emit = app.clone();
    tokio::task::spawn_blocking(move || {
        let result = library_files::undo_relocate_assets(&store)?;
        for path in &result.restored_paths {
            if std::path::Path::new(path).is_file() {
                app_for_emit
                    .asset_protocol_scope()
                    .allow_file(path)
                    .map_err(|error| error.to_string())?;
            }
        }
        let _ = app_for_emit.emit("asset-facts-updated", "");
        let _ = app_for_emit.emit("sort-availability-updated", ());
        Ok(result)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn get_relocate_assets_undo(
    state: State<'_, AppState>,
) -> Result<Option<library_files::RelocateUndoSummary>> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || library_files::get_relocate_assets_undo(&store))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn repair_soulseek_metadata(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<storage::SoulseekMetadataRepairReport> {
    let store = state.store.clone();
    let app_for_emit = app.clone();
    tokio::task::spawn_blocking(move || {
        let report = store.repair_soulseek_missing_metadata_job()?;
        if report.repaired_count > 0 {
            let _ = app_for_emit.emit("asset-facts-updated", "");
            let _ = app_for_emit.emit("sort-availability-updated", ());
        }
        Ok(report)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn choose_music_directory(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<String>> {
    use tauri_plugin_dialog::DialogExt;
    let picker = app.clone();
    let picked = tauri::async_runtime::spawn_blocking(move || {
        picker
            .dialog()
            .file()
            .set_title("Choose your music folder")
            .blocking_pick_folder()
    })
    .await
    .map_err(|e| e.to_string())?;
    let Some(picked) = picked else {
        return Ok(None);
    };
    let path = picked.into_path().map_err(|e| e.to_string())?;
    let probe = path.join(format!(".burrata-write-check-{}", uuid::Uuid::new_v4()));
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .map_err(|e| format!("This folder is not writable: {e}"))?;
    std::fs::remove_file(&probe).map_err(|e| e.to_string())?;
    let mut settings = state.store.settings()?;
    let directory = path
        .to_str()
        .ok_or("Folder path is not valid UTF-8")?
        .to_owned();
    settings.music_directory = directory.clone();
    save_settings(app, state, settings)?;
    Ok(Some(directory))
}
/// A Spotify link passed on the command line (for example by the desktop's
/// URL handler). Held until the frontend asks for it after registering its
/// listeners, so the link is never emitted before anything can receive it.
static LAUNCH_SPOTIFY_LINK: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Canonical `https://open.spotify.com/{kind}/{id}` for a supported argument:
/// an open.spotify.com URL (optionally with an `intl-xx` locale segment and a
/// query) or a `spotify:{kind}:{id}` URI.
fn spotify_link_from_arg(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > 2048 {
        return None;
    }
    let valid = |kind: &str, id: &str| {
        matches!(kind, "track" | "artist" | "album" | "playlist")
            && id.len() == 22
            && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
    };
    if let Some(rest) = raw.strip_prefix("spotify:") {
        let (kind, id) = rest.split_once(':')?;
        return valid(kind, id).then(|| format!("https://open.spotify.com/{kind}/{id}"));
    }
    let url = url::Url::parse(raw).ok()?;
    if url.scheme() != "https"
        || url.host_str() != Some("open.spotify.com")
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let segments = url
        .path_segments()?
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>();
    let (kind, id) = match segments.as_slice() {
        [kind, id] => (*kind, *id),
        [locale, kind, id] if locale.starts_with("intl-") && locale.len() <= 10 => (*kind, *id),
        _ => return None,
    };
    valid(kind, id).then(|| format!("https://open.spotify.com/{kind}/{id}"))
}

fn launch_spotify_link(args: impl IntoIterator<Item = String>) -> Option<String> {
    args.into_iter()
        .take(32)
        .find_map(|arg| spotify_link_from_arg(&arg))
}

#[tauri::command]
fn take_launch_spotify_link() -> Option<String> {
    LAUNCH_SPOTIFY_LINK
        .lock()
        .ok()
        .and_then(|mut link| link.take())
}

#[cfg(test)]
mod launch_spotify_link_tests {
    use super::*;

    #[test]
    fn launch_arguments_accept_spotify_urls_and_uris_only() {
        assert_eq!(
            launch_spotify_link([
                "--flag".to_owned(),
                "spotify:track:4uLU6hMCjMI75M1A2tKUQC".to_owned()
            ]),
            Some("https://open.spotify.com/track/4uLU6hMCjMI75M1A2tKUQC".into())
        );
        assert_eq!(
            spotify_link_from_arg(
                "https://open.spotify.com/intl-de/album/4uLU6hMCjMI75M1A2tKUQC?si=abc"
            ),
            Some("https://open.spotify.com/album/4uLU6hMCjMI75M1A2tKUQC".into())
        );
        assert_eq!(
            spotify_link_from_arg("http://open.spotify.com/track/4uLU6hMCjMI75M1A2tKUQC"),
            None
        );
        assert_eq!(
            spotify_link_from_arg("https://evil.test/track/4uLU6hMCjMI75M1A2tKUQC"),
            None
        );
        assert_eq!(
            spotify_link_from_arg("spotify:show:4uLU6hMCjMI75M1A2tKUQC"),
            None
        );
        assert_eq!(spotify_link_from_arg("spotify:track:short"), None);
        assert_eq!(
            launch_spotify_link(["/home/user/music.mp3".to_owned()]),
            None
        );
    }
}

#[tauri::command]
fn get_browser_install_status() -> install_integration::InstallStatus {
    install_integration::status()
}
#[tauri::command]
fn register_browser_host(app: tauri::AppHandle) -> Result<install_integration::InstallStatus> {
    install_integration::register(&release_resource_root(&app)?)
}
#[tauri::command]
fn unregister_browser_host() -> Result<install_integration::InstallStatus> {
    install_integration::unregister()
}

#[tauri::command]
async fn get_subsonic_status(state: State<'_, AppState>) -> Result<subsonic::Status> {
    let Ok(_library_write) = state.store.try_library_write() else {
        return state.subsonic.status();
    };
    state.subsonic.status_with_existing_login().await
}

#[tauri::command]
async fn connect_subsonic(
    state: State<'_, AppState>,
    endpoint: String,
    username: String,
    password: String,
) -> Result<subsonic::Status> {
    let _library_write = state.store.try_library_write()?;
    state.subsonic.connect(&endpoint, &username, password).await
}

#[tauri::command]
async fn disconnect_subsonic(state: State<'_, AppState>) -> Result<subsonic::Status> {
    let _library_write = state.store.try_library_write()?;
    state.subsonic.disconnect().await
}

#[tauri::command]
async fn set_subsonic_preferences(
    state: State<'_, AppState>,
    visible: bool,
    allow_fallback: bool,
) -> Result<subsonic::Status> {
    let _library_write = state.store.try_library_write()?;
    state.subsonic.preferences(visible, allow_fallback).await
}

#[tauri::command]
fn browse_subsonic(
    state: State<'_, AppState>,
    query: String,
    offset: usize,
    limit: usize,
    scope: Option<subsonic::BrowseScope>,
) -> Result<subsonic::Page> {
    state.subsonic.page(&query, offset, limit, scope)
}

#[tauri::command]
async fn get_subsonic_track_artwork(
    state: State<'_, AppState>,
    track_id: String,
) -> Result<Option<String>> {
    state.subsonic.track_artwork(&track_id).await
}

#[tauri::command]
async fn refresh_subsonic(state: State<'_, AppState>) -> Result<subsonic::Status> {
    let _library_write = state.store.try_library_write()?;
    state.subsonic.refresh().await
}

#[tauri::command]
async fn get_jellyfin_status(state: State<'_, AppState>) -> Result<subsonic::Status> {
    let Ok(_library_write) = state.store.try_library_write() else {
        return state.jellyfin.status();
    };
    state.jellyfin.status_with_existing_login().await
}

#[tauri::command]
async fn connect_jellyfin(
    state: State<'_, AppState>,
    endpoint: String,
    username: String,
    password: String,
) -> Result<subsonic::Status> {
    let _library_write = state.store.try_library_write()?;
    state.jellyfin.connect(&endpoint, &username, password).await
}

#[tauri::command]
async fn disconnect_jellyfin(state: State<'_, AppState>) -> Result<subsonic::Status> {
    let _library_write = state.store.try_library_write()?;
    state.jellyfin.disconnect().await
}

#[tauri::command]
async fn refresh_jellyfin(state: State<'_, AppState>) -> Result<subsonic::Status> {
    let _library_write = state.store.try_library_write()?;
    state.jellyfin.refresh().await
}

#[tauri::command]
async fn set_jellyfin_preferences(
    state: State<'_, AppState>,
    visible: bool,
    allow_fallback: bool,
) -> Result<subsonic::Status> {
    let _library_write = state.store.try_library_write()?;
    state.jellyfin.preferences(visible, allow_fallback).await
}

#[tauri::command]
fn browse_jellyfin(
    state: State<'_, AppState>,
    query: String,
    offset: usize,
    limit: usize,
    scope: Option<subsonic::BrowseScope>,
) -> Result<subsonic::Page> {
    state.jellyfin.page(&query, offset, limit, scope)
}

#[tauri::command]
async fn get_jellyfin_track_artwork(
    state: State<'_, AppState>,
    track_id: String,
) -> Result<Option<String>> {
    state.jellyfin.track_artwork(&track_id).await
}

#[tauri::command]
async fn seed_subsonic(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    discovered: bool,
) -> Result<Option<subsonic::Status>> {
    use tauri_plugin_dialog::DialogExt;
    let path = if discovered {
        None
    } else {
        let selected = tauri::async_runtime::spawn_blocking(move || {
            app.dialog()
                .file()
                .add_filter("Strawberry database", &["db", "sqlite", "sqlite3"])
                .blocking_pick_file()
        })
        .await
        .map_err(|_| "Could not open the file picker")?;
        let Some(selected) = selected else {
            return Ok(None);
        };
        Some(
            selected
                .into_path()
                .map_err(|_| "Choose a local Strawberry database")?,
        )
    };
    let _library_write = state.store.try_library_write()?;
    state.subsonic.import_strawberry(path).await.map(Some)
}

fn youtube_manager() -> Result<&'static youtube_support::YouTubeSupportManager> {
    youtube_support::global().ok_or("YouTube support is not initialized".into())
}
#[tauri::command]
async fn youtube_support_status() -> Result<youtube_support::SupportStatus> {
    Ok(youtube_manager()?.status().await)
}
#[tauri::command]
async fn youtube_support_check(channel: Option<String>) -> Result<youtube_support::UpdateCheck> {
    match channel.as_deref().unwrap_or("recommended") {
        "recommended" => Ok(youtube_manager()?.check_recommended_update().await),
        "stable" => youtube_manager()?.check_stable_update().await,
        "nightly" => youtube_manager()?.check_advanced_update().await,
        _ => Err("Choose stable, recommended or nightly".into()),
    }
}
#[tauri::command]
async fn youtube_support_update(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    channel: Option<String>,
    operation_id: Option<uuid::Uuid>,
) -> Result<youtube_support::SupportStatus> {
    if state
        .store
        .list_jobs()?
        .iter()
        .any(|j| !matches!(j.state.as_str(), "completed" | "failed" | "cancelled"))
    {
        return Err("Finish or cancel active downloads before changing YouTube support".into());
    }
    let progress = |progress: youtube_support::UpdateProgress| {
        if let Some(operation_id) = operation_id {
            let _ = app.emit(
                "youtube-support-update-progress",
                serde_json::json!({
                    "operationId": operation_id,
                    "progress": progress
                }),
            );
        }
    };
    match channel.as_deref().unwrap_or("recommended") {
        "recommended" => youtube_manager()?.update_recommended().await,
        "stable" | "nightly"
            if !acquisition::uses_managed_ytdlp(&state.store.settings()?.yt_dlp_path) =>
        {
            Err("Burrata uses an externally managed yt-dlp executable".into())
        }
        "stable" => youtube_manager()?.update_stable(progress).await,
        "nightly" => youtube_manager()?.update_advanced(progress).await,
        _ => Err("Choose stable, recommended or nightly".into()),
    }
}
#[tauri::command]
async fn youtube_support_rollback(
    state: State<'_, AppState>,
) -> Result<youtube_support::SupportStatus> {
    if state
        .store
        .list_jobs()?
        .iter()
        .any(|j| !matches!(j.state.as_str(), "completed" | "failed" | "cancelled"))
    {
        return Err("Finish or cancel active downloads before changing YouTube support".into());
    }
    youtube_manager()?.rollback().await
}
#[tauri::command]
async fn youtube_support_diagnose(
    url: Option<String>,
) -> Result<youtube_support::SupportDiagnosis> {
    Ok(youtube_manager()?.diagnose_url(url.as_deref()).await)
}

#[tauri::command]
async fn get_radio_stations(state: State<'_, AppState>) -> Result<Vec<radio::RadioStation>> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || radio::get_radio_stations_saved(&store))
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn search_radio_stations(
    query: String,
    country: Option<String>,
    tag: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<radio::RadioStation>> {
    radio::search_radio_stations(query, country, tag, limit).await
}
#[tauri::command]
fn add_radio_station(
    state: State<'_, AppState>,
    station: radio::RadioStation,
) -> Result<Vec<radio::RadioStation>> {
    radio::add_radio_station(station, &state.store)
}
#[tauri::command]
async fn add_custom_radio_station(
    state: State<'_, AppState>,
    name: String,
    url: String,
) -> Result<Vec<radio::RadioStation>> {
    radio::add_custom_radio_station(name, url, &state.store).await
}
#[tauri::command]
async fn edit_radio_station_url(
    state: State<'_, AppState>,
    station_id: String,
    url: String,
) -> Result<Vec<radio::RadioStation>> {
    radio::edit_radio_station_url(station_id, url, &state.store).await
}
#[tauri::command]
async fn list_radio_playlist_targets(state: State<'_, AppState>) -> Result<Vec<Collection>> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || radio::list_radio_playlist_targets(&store))
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn get_radio_playlist_option(
    state: State<'_, AppState>,
    station_id: String,
) -> Result<radio::RadioPlaylistOption> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || radio::get_radio_playlist_option(&store, &station_id))
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
fn set_radio_playlist_option(
    state: State<'_, AppState>,
    station_id: String,
    enabled: bool,
    collection_id: Option<String>,
) -> Result<radio::RadioPlaylistOption> {
    radio::set_radio_playlist_option(&state.store, &station_id, enabled, collection_id.as_deref())
}
#[tauri::command]
fn remove_radio_station(
    state: State<'_, AppState>,
    station_id: String,
) -> Result<Vec<radio::RadioStation>> {
    radio::remove_radio_station(station_id, &state.store)
}
#[tauri::command]
fn rename_radio_station(
    state: State<'_, AppState>,
    station_id: String,
    name: String,
) -> Result<Vec<radio::RadioStation>> {
    radio::rename_radio_station(station_id, name, &state.store)
}
#[tauri::command]
async fn resolve_radio_station_artwork(
    state: State<'_, AppState>,
    station_id: String,
) -> Result<Option<String>> {
    radio::resolve_station_artwork(station_id, &state.store).await
}
#[tauri::command]
async fn resolve_radio_station_artwork_large(
    state: State<'_, AppState>,
    station_id: String,
) -> Result<Option<String>> {
    radio::resolve_station_artwork_large(station_id, &state.store).await
}

#[tauri::command]
async fn get_station_details(
    state: State<'_, AppState>,
    station_id: String,
) -> Result<radio::RadioStationDetails> {
    radio::get_station_details(station_id, &state.store).await
}
#[tauri::command]
async fn poll_radio_station(
    state: State<'_, AppState>,
    station_id: String,
    recognize: bool,
) -> Result<radio::RadioMetadata> {
    let enabled = state
        .store
        .get_json_preference("radioRecognitionEnabled.v1")?
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let before = if state.playback.native_enabled() {
        state.playback.snapshot()
    } else {
        state.automation.playback_tracking_snapshot()
    };
    let mut result =
        radio::poll_radio_station(station_id.clone(), recognize && enabled, &state.store).await?;
    let snapshot = if state.playback.native_enabled() {
        state.playback.snapshot()
    } else {
        state.automation.playback_tracking_snapshot()
    };
    let generation_field = if state.playback.native_enabled() {
        "generation"
    } else {
        "sourceGeneration"
    };
    if before[generation_field] != snapshot[generation_field]
        || before["sessionId"] != snapshot["sessionId"]
    {
        return Err("Playback changed during station metadata lookup".into());
    }
    let active_id = snapshot["trackId"]
        .as_str()
        .or_else(|| snapshot["track"]["id"].as_str());
    if active_id == Some(format!("radio:{station_id}").as_str()) {
        if let Some(generation) = snapshot[if state.playback.native_enabled() {
            "generation"
        } else {
            "sourceGeneration"
        }]
        .as_u64()
        {
            result.now_playing =
                radio::reconcile_played_radio_metadata(&station_id, generation, result.now_playing);
        }
    }
    Ok(result)
}
#[tauri::command]
async fn identify_radio_station(
    state: State<'_, AppState>,
    station_id: String,
    capture_id: Option<String>,
) -> Result<radio::RadioMetadata> {
    if state.playback.native_enabled() {
        state
            .playback
            .identify_radio_for(&station_id, capture_id)
            .await
    } else {
        radio::identify_radio_station(station_id, &state.store).await
    }
}
#[tauri::command]
fn get_mpv_status() -> external_player::MpvStatus {
    external_player::status()
}
#[tauri::command]
async fn open_in_mpv(
    state: State<'_, AppState>,
    source: String,
    start_seconds: Option<f64>,
    end_seconds: Option<f64>,
    video: bool,
) -> Result<()> {
    external_player::open_in_mpv_with_provider_support(
        &source,
        start_seconds,
        end_seconds,
        video,
        &state.store.settings()?.yt_dlp_path,
    )
    .await
}
#[tauri::command]
async fn get_radio_metadata(station_id: String) -> Result<radio::RadioMetadata> {
    radio::get_radio_metadata(station_id).await
}

#[tauri::command]
async fn get_sidebar_layout(state: State<'_, AppState>) -> Result<sidebar_layout::SidebarLayout> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || sidebar_layout::load(&store))
        .await
        .map_err(|error| error.to_string())?
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct CreateBackupOptions {
    include_media: bool,
}

#[tauri::command]
async fn inspect_backup(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<backup_manager::BackupPreview>> {
    use tauri_plugin_dialog::DialogExt;
    let picker = app.clone();
    let selected = tauri::async_runtime::spawn_blocking(move || {
        picker
            .dialog()
            .file()
            .add_filter("Burrata backup", &["burrata-backup"])
            .blocking_pick_file()
    })
    .await
    .map_err(|e| e.to_string())?;
    let Some(selected) = selected else {
        return Ok(None);
    };
    let path = selected.into_path().map_err(|e| e.to_string())?;
    let manager = state.backup_manager.clone();
    tauri::async_runtime::spawn_blocking(move || manager.inspect_path(&path))
        .await
        .map_err(|e| e.to_string())?
        .map(Some)
}

#[tauri::command]
async fn consume_import_drop(
    state: State<'_, AppState>,
    token: String,
) -> Result<import_drop::ConsumedImportDrop> {
    let claim = state.import_drops.consume(&token)?;
    match claim {
        import_drop::ImportDropClaim::Multiple(count) => Err(format!(
            "Drop one supported file at a time; {count} files were dropped."
        )),
        import_drop::ImportDropClaim::Empty => {
            Err("Drop one supported playlist or Burrata backup file.".into())
        }
        import_drop::ImportDropClaim::One(path) => match import_drop::classify_path(&path)? {
            import_drop::ImportDropKind::Playlist => {
                let (name, text) = tauri::async_runtime::spawn_blocking(move || {
                    import_drop::read_playlist_file(&path)
                })
                .await
                .map_err(|error| error.to_string())??;
                Ok(import_drop::ConsumedImportDrop::Playlist { name, text })
            }
            import_drop::ImportDropKind::Backup => {
                let manager = state.backup_manager.clone();
                let preview = tauri::async_runtime::spawn_blocking(move || {
                    let canonical = import_drop::prepare_backup_path(&path)?;
                    manager.inspect_path(&canonical)
                })
                .await
                .map_err(|error| error.to_string())??;
                Ok(import_drop::ConsumedImportDrop::Backup { preview })
            }
        },
    }
}

#[tauri::command]
async fn create_backup(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    options: CreateBackupOptions,
) -> Result<serde_json::Value> {
    use tauri_plugin_dialog::DialogExt;
    let picker = app.clone();
    let selected = tauri::async_runtime::spawn_blocking(move || {
        picker
            .dialog()
            .file()
            .add_filter("Burrata backup", &["burrata-backup"])
            .set_file_name("Burrata-backup.burrata-backup")
            .blocking_save_file()
    })
    .await
    .map_err(|e| e.to_string())?;
    let Some(selected) = selected else {
        return Ok(serde_json::json!({"jobId":null}));
    };
    let mut destination = selected.into_path().map_err(|e| e.to_string())?;
    if destination.extension().and_then(|v| v.to_str()) != Some("burrata-backup") {
        let mut name = destination.file_name().unwrap_or_default().to_os_string();
        name.push(".burrata-backup");
        destination.set_file_name(name);
    }
    let job_id =
        state
            .backup_manager
            .start_create(app, destination, options.include_media, false)?;
    Ok(serde_json::json!({"jobId":job_id}))
}

#[tauri::command]
fn submit_backup_checkpoint(
    state: State<'_, AppState>,
    response: backup_manager::FrontendCheckpointResponse,
) -> Result<()> {
    state.backup_manager.submit_frontend_checkpoint(response)
}

#[tauri::command]
async fn estimate_backup(
    state: State<'_, AppState>,
    include_media: bool,
) -> Result<backup_manager::BackupEstimate> {
    let manager = state.backup_manager.clone();
    tauri::async_runtime::spawn_blocking(move || manager.estimate(include_media))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
fn get_backup_job(
    state: State<'_, AppState>,
    job_id: String,
) -> Result<backup_manager::BackupJobStatus> {
    state.backup_manager.status(&job_id)
}

#[tauri::command]
fn get_active_backup_job(
    state: State<'_, AppState>,
) -> Result<Option<backup_manager::BackupJobStatus>> {
    state.backup_manager.active_job_status()
}

#[tauri::command]
fn cancel_backup_job(state: State<'_, AppState>, job_id: String) -> Result<()> {
    state.backup_manager.cancel(&job_id)
}

#[tauri::command]
fn restore_backup(
    state: State<'_, AppState>,
    app: tauri::AppHandle,
    preview_id: String,
    options: backup_manager::RestoreRequest,
) -> Result<serde_json::Value> {
    let job_id = state
        .backup_manager
        .start_restore(app, preview_id, options)?;
    Ok(serde_json::json!({"jobId":job_id}))
}

#[derive(Debug)]
pub(crate) enum FactoryResetFailure {
    Prepare(String),
    Permit(String),
    JobReservation(String),
    PendingRestoreProbe(String),
    PendingRestorePresent(String),
    ProtectedDestination(String),
    ResetInventory(factory_reset::InventoryRefusal),
    ResetJournalRead(String),
    ResetJournalExists(String),
    ResetJournalWrite(String),
}

impl FactoryResetFailure {
    fn into_message(self) -> String {
        match self {
            Self::Prepare(message)
            | Self::Permit(message)
            | Self::JobReservation(message)
            | Self::PendingRestoreProbe(message)
            | Self::PendingRestorePresent(message)
            | Self::ProtectedDestination(message)
            | Self::ResetJournalRead(message)
            | Self::ResetJournalExists(message)
            | Self::ResetJournalWrite(message) => message,
            Self::ResetInventory(failure) => failure.message,
        }
    }

    #[cfg(all(target_os = "linux", feature = "recovery-package-qualification"))]
    fn category(&self) -> &'static str {
        match self {
            Self::Prepare(_) => "reset_prepare",
            Self::Permit(_) => "reset_permit",
            Self::JobReservation(_) => "reset_job_reservation",
            Self::PendingRestoreProbe(_) => "reset_pending_restore_probe",
            Self::PendingRestorePresent(_) => "reset_pending_restore_present",
            Self::ProtectedDestination(_) => "reset_protected_destination",
            Self::ResetInventory(_) => "reset_inventory",
            Self::ResetJournalRead(_) => "reset_journal_read",
            Self::ResetJournalExists(_) => "reset_journal_exists",
            Self::ResetJournalWrite(_) => "reset_journal_write",
        }
    }
}

#[tauri::command]
async fn factory_reset(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    confirmation: String,
) -> Result<()> {
    factory_reset_with_failure(app, state, confirmation)
        .await
        .map_err(FactoryResetFailure::into_message)
}

async fn factory_reset_with_failure(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    confirmation: String,
) -> std::result::Result<(), FactoryResetFailure> {
    use FactoryResetFailure::{Permit, Prepare};

    factory_reset::validate_confirmation(&confirmation).map_err(Prepare)?;
    let store = state.store.clone();
    let backups = state.backup_manager.clone();
    let freeze = state.factory_reset_freeze.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut freeze = freeze
            .lock()
            .map_err(|_| Prepare("Factory reset is unavailable".into()))?;
        if freeze.is_some() {
            return Err(Prepare("A factory reset is already pending.".into()));
        }
        let permit = store.try_restore_permit().map_err(|_| {
            Permit("Wait for library tasks to finish before resetting Burrata.".into())
        })?;
        let settings = store.settings().map_err(Prepare)?;
        let protected_paths: Vec<PathBuf> = std::iter::once(settings.music_directory)
            .chain(settings.playlist_directories)
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .chain(backups.get_schedule().map_err(Prepare)?.destination)
            .collect();
        backups.stage_factory_reset(&protected_paths)?;
        *freeze = Some(permit);
        Ok(())
    })
    .await
    .map_err(|error| Prepare(error.to_string()))??;
    if !request_staged_recovery_restart(&app, StagedRecoveryRestart::Reset) {
        app.request_restart();
    }
    Ok(())
}

#[tauri::command]
fn get_factory_reset_status(state: State<'_, AppState>) -> Result<factory_reset::Status> {
    factory_reset::status(&state.profile_dir)
}

#[tauri::command]
fn ack_factory_reset(state: State<'_, AppState>, reset_id: uuid::Uuid) -> Result<()> {
    factory_reset::acknowledge(&state.profile_dir, reset_id)
}

// Async + blocking pool: counting pending source preparation reads the whole
// library, and a synchronous command would run on (and freeze) the main thread.
#[tauri::command]
async fn get_restore_work_policy(
    state: State<'_, AppState>,
) -> Result<restore_work_policy::RestoreWorkPolicyState> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || restore_work_policy::state(&store))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn review_restored_automatic_work(
    state: State<'_, AppState>,
    resume: restore_work_policy::ResumeAutomaticWork,
) -> Result<restore_work_policy::RestoreWorkPolicyState> {
    let store = state.store.clone();
    let analysis = state.analysis.clone();
    let autotag = state.autotag.clone();
    let acquisition = state.acquisition.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let reviewed = restore_work_policy::review(&store, resume.clone())?;
        if resume.metadata_retag_analysis {
            analysis.queue(None, false)?;
        }
        if resume.asset_autotag {
            autotag.resume_restored_work()?;
        }
        if resume.background_source_preparation {
            source_preparation::schedule_saved(acquisition);
        }
        if resume.playlist_enrichment {
            playlist_enrichment::wake();
        }
        Ok(reviewed)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
fn preview_backup_restore(
    state: State<'_, AppState>,
    preview_id: String,
    options: backup_manager::RestorePreviewOptions,
) -> Result<backup_state::RestoreStateSummary> {
    state
        .backup_manager
        .preview_restore_selection(&preview_id, options)
}

#[tauri::command]
async fn choose_backup_restore_root(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    preview_id: String,
    root_key: String,
) -> Result<Option<backup_manager::BackupMediaRootPreview>> {
    use tauri_plugin_dialog::DialogExt;
    let picker = app.clone();
    let selected = tauri::async_runtime::spawn_blocking(move || {
        picker
            .dialog()
            .file()
            .set_title("Choose audio restore folder")
            .blocking_pick_folder()
    })
    .await
    .map_err(|e| e.to_string())?;
    let Some(selected) = selected else {
        return Ok(None);
    };
    let destination = selected.into_path().map_err(|e| e.to_string())?;
    state
        .backup_manager
        .register_restore_root(&preview_id, &root_key, &destination)
        .map(Some)
}

#[tauri::command]
async fn get_backup_schedule(state: State<'_, AppState>) -> Result<backup_manager::BackupSchedule> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let backup_manager = state.backup_manager.clone();
    tokio::task::spawn_blocking(move || backup_manager.get_schedule())
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
fn set_backup_schedule(
    state: State<'_, AppState>,
    schedule: backup_manager::BackupSchedule,
) -> Result<backup_manager::BackupSchedule> {
    state.backup_manager.set_schedule(schedule)
}

#[tauri::command]
async fn choose_backup_schedule_destination(app: tauri::AppHandle) -> Result<Option<PathBuf>> {
    use tauri_plugin_dialog::DialogExt;
    let picker = app.clone();
    let selected = tauri::async_runtime::spawn_blocking(move || {
        picker
            .dialog()
            .file()
            .set_title("Choose automatic backup folder")
            .blocking_pick_folder()
    })
    .await
    .map_err(|e| e.to_string())?;
    selected
        .map(|path| path.into_path().map_err(|e| e.to_string()))
        .transpose()
}

#[tauri::command]
async fn export_backup_settings(app: tauri::AppHandle, state: State<'_, AppState>) -> Result<bool> {
    use tauri_plugin_dialog::DialogExt;
    let picker = app.clone();
    let selected = tauri::async_runtime::spawn_blocking(move || {
        picker
            .dialog()
            .file()
            .add_filter("Burrata settings", &["json"])
            .set_file_name("Burrata-settings.json")
            .blocking_save_file()
    })
    .await
    .map_err(|error| error.to_string())?;
    let Some(selected) = selected else {
        return Ok(false);
    };
    let mut destination = selected.into_path().map_err(|error| error.to_string())?;
    if destination
        .extension()
        .and_then(|extension| extension.to_str())
        != Some("json")
    {
        destination.set_extension("json");
    }
    let manager = state.backup_manager.clone();
    let checkpoint_app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        manager.export_settings(&checkpoint_app, &destination)
    })
    .await
    .map_err(|error| error.to_string())??;
    Ok(true)
}

#[tauri::command]
async fn inspect_backup_settings(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<backup_state::SettingsImportPreview>> {
    use tauri_plugin_dialog::DialogExt;
    let picker = app.clone();
    let selected = tauri::async_runtime::spawn_blocking(move || {
        picker
            .dialog()
            .file()
            .add_filter("Burrata settings", &["json"])
            .blocking_pick_file()
    })
    .await
    .map_err(|error| error.to_string())?;
    let Some(selected) = selected else {
        return Ok(None);
    };
    let path = selected.into_path().map_err(|error| error.to_string())?;
    let manager = state.backup_manager.clone();
    tauri::async_runtime::spawn_blocking(move || manager.inspect_settings_path(&path))
        .await
        .map_err(|error| error.to_string())?
        .map(Some)
}

#[tauri::command]
fn apply_backup_settings(
    state: State<'_, AppState>,
    preview_id: String,
    selection: backup_state::SettingsImportSelection,
) -> Result<backup_manager::SettingsImportResult> {
    state
        .backup_manager
        .apply_settings_import(&preview_id, selection)
}

#[tauri::command]
async fn get_backup_frontend_preferences(
    state: State<'_, AppState>,
) -> Result<Option<backup_frontend_preferences::ReadResponse>> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    let session_id = state.backup_frontend_preference_session_id.clone();
    tokio::task::spawn_blocking(move || {
        backup_frontend_preferences::read_or_migrate(&store, &session_id)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn ack_backup_frontend_preferences(
    state: State<'_, AppState>,
    nonce: String,
    receipt_session_id: String,
) -> Result<backup_frontend_preferences::AckResult> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    let session_id = state.backup_frontend_preference_session_id.clone();
    tokio::task::spawn_blocking(move || {
        backup_frontend_preferences::acknowledge(&store, &session_id, &nonce, &receipt_session_id)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn get_backup_playback_restore(
    state: State<'_, AppState>,
) -> Result<Option<serde_json::Value>> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let session_id = state.backup_frontend_preference_session_id.clone();
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || backup_state::read_playback_handoff(&store, session_id))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn ack_backup_playback_restore(
    state: State<'_, AppState>,
    nonce: String,
    receipt_session_id: String,
) -> Result<backup_frontend_preferences::AckResult> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    let session_id = state.backup_frontend_preference_session_id.clone();
    tokio::task::spawn_blocking(move || {
        backup_frontend_preferences::acknowledge_key(
            &store,
            &session_id,
            backup_state::BACKUP_PLAYBACK_HANDOFF_KEY,
            &nonce,
            &receipt_session_id,
        )
    })
    .await
    .map_err(|error| error.to_string())?
}
#[tauri::command]
fn save_sidebar_layout(
    state: State<'_, AppState>,
    layout: sidebar_layout::SidebarLayout,
) -> Result<sidebar_layout::SidebarLayout> {
    sidebar_layout::save(&state.store, layout)
}

#[tauri::command]
async fn get_connections(state: State<'_, AppState>) -> Result<connections::ConnectionStatus> {
    let manager = state.connections.clone();
    tokio::task::spawn_blocking(move || manager.status())
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn save_connections(
    state: State<'_, AppState>,
    update: connections::ConnectionUpdate,
) -> Result<connections::ConnectionStatus> {
    let manager = state.connections.clone();
    tokio::task::spawn_blocking(move || manager.update(update))
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn import_onetagger_discogs(
    state: State<'_, AppState>,
    session_only: Option<bool>,
) -> Result<connections::ConnectionStatus> {
    let manager = state.connections.clone();
    tokio::task::spawn_blocking(move || {
        connections::import_onetagger_discogs(&manager, session_only.unwrap_or(false))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn list_directory_browser_roots(
    state: State<'_, AppState>,
) -> Result<Vec<directory_browser::DirectoryRoot>> {
    let manager = state.directory_browser.clone();
    tokio::task::spawn_blocking(move || manager.roots())
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn list_directory_browser_children(
    state: State<'_, AppState>,
    root_id: String,
    relative_path: String,
) -> Result<directory_browser::DirectoryChildren> {
    let manager = state.directory_browser.clone();
    tokio::task::spawn_blocking(move || manager.children(&root_id, &relative_path))
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn choose_directory_browser_root(app: tauri::AppHandle) -> Result<Option<serde_json::Value>> {
    use tauri_plugin_dialog::DialogExt;
    let picked = tauri::async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .set_title("Choose a directory to browse")
            .blocking_pick_folder()
    })
    .await
    .map_err(|error| error.to_string())?;
    let Some(picked) = picked else {
        return Ok(None);
    };
    let path = picked
        .into_path()
        .map_err(|_| "Chosen directory path is unavailable".to_owned())?;
    let path = path.to_str().ok_or("Chosen directory path is not UTF-8")?;
    // Selection alone never registers a root or changes Music/playlist settings.
    Ok(Some(serde_json::json!({"path":path})))
}
#[tauri::command]
async fn add_directory_browser_root(
    state: State<'_, AppState>,
    path: String,
) -> Result<directory_browser::DirectoryRoot> {
    let manager = state.directory_browser.clone();
    tokio::task::spawn_blocking(move || manager.add_root(&path))
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn remove_directory_browser_root(state: State<'_, AppState>, root_id: String) -> Result<()> {
    let manager = state.directory_browser.clone();
    tokio::task::spawn_blocking(move || manager.remove_root(&root_id))
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn start_directory_browser_sort_availability(
    state: State<'_, AppState>,
    root_id: String,
    relative_path: String,
    query: Option<String>,
    duration_min: Option<f64>,
    duration_max: Option<f64>,
) -> Result<directory_browser::DirectorySortAvailabilityJob> {
    let manager = state.directory_browser.clone();
    tauri::async_runtime::spawn(async move {
        manager.start_sort_availability(
            &root_id,
            &relative_path,
            directory_browser::DirectoryBrowseOptions {
                query,
                duration_min,
                duration_max,
                ..Default::default()
            },
        )
    })
    .await
    .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn get_directory_browser_sort_availability(
    state: State<'_, AppState>,
    job_id: String,
) -> Result<directory_browser::DirectorySortAvailabilityJob> {
    let manager = state.directory_browser.clone();
    tokio::task::spawn_blocking(move || manager.get_sort_availability(&job_id))
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn cancel_directory_browser_sort_availability(
    state: State<'_, AppState>,
    job_id: String,
) -> Result<directory_browser::DirectorySortAvailabilityJob> {
    let manager = state.directory_browser.clone();
    tokio::task::spawn_blocking(move || manager.cancel_sort_availability(&job_id))
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn browse_directory_browser(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    root_id: String,
    relative_path: String,
    offset: usize,
    limit: usize,
    query: Option<String>,
    sort_field: Option<String>,
    sort_direction: Option<String>,
    duration_min: Option<f64>,
    duration_max: Option<f64>,
) -> Result<directory_browser::DirectoryPage> {
    let manager = state.directory_browser.clone();
    tokio::task::spawn_blocking(move || -> Result<directory_browser::DirectoryPage> {
        let options = directory_browser::DirectoryBrowseOptions {
            query,
            sort_field,
            sort_direction,
            duration_min,
            duration_max,
        };
        let page =
            manager.browse_with_options(&root_id, &relative_path, offset, limit, &options)?;
        for file in &page.files {
            let Some(track) = file.track.as_ref() else {
                continue;
            };
            // Only fingerprint-validated, indexed files returned by this registered
            // directory browse receive exact-file scope. Never grant a root/glob.
            if track.local_path.as_deref() != Some(file.path.as_str())
                || file.asset_id.is_none()
                || track.asset_id != file.asset_id
            {
                return Err("Directory file asset binding is invalid".into());
            }
            app.asset_protocol_scope()
                .allow_file(Path::new(&file.path))
                .map_err(|_| "Directory file playback scope is unavailable".to_owned())?;
        }
        Ok(page)
    })
    .await
    .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn start_directory_browser_scan(
    state: State<'_, AppState>,
    root_id: String,
) -> Result<directory_browser::DirectoryScan> {
    let manager = state.directory_browser.clone();
    // start_scan creates the async indexing worker and must retain runtime context.
    tauri::async_runtime::spawn(async move { manager.start_scan(&root_id) })
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn get_directory_browser_scan(
    state: State<'_, AppState>,
    job_id: String,
) -> Result<directory_browser::DirectoryScan> {
    let manager = state.directory_browser.clone();
    tokio::task::spawn_blocking(move || manager.scan_status(&job_id))
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn cancel_directory_browser_scan(
    state: State<'_, AppState>,
    job_id: String,
) -> Result<directory_browser::DirectoryScan> {
    let manager = state.directory_browser.clone();
    tokio::task::spawn_blocking(move || manager.cancel_scan(&job_id))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn list_local_playlists(
    state: State<'_, AppState>,
) -> Result<Vec<playlist_files::LocalPlaylistFile>> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || playlist_files::list_local_playlists(&store.settings()?))
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn scan_local_playlists(
    state: State<'_, AppState>,
) -> Result<playlist_files::LocalPlaylistScan> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || playlist_files::scan_local_playlists(&store.settings()?))
        .await
        .map_err(|e| e.to_string())?
}
#[derive(Default)]
struct StartupPlaylistWatcher {
    stopping: bool,
    watcher: Option<playlist_watch::PlaylistWatcher>,
}

const STARTUP_READINESS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

async fn wait_for_startup_readiness(readiness: &std::sync::atomic::AtomicBool) {
    wait_for_startup_readiness_or_timeout(readiness, STARTUP_READINESS_TIMEOUT).await;
}

async fn wait_for_startup_readiness_or_timeout(
    readiness: &std::sync::atomic::AtomicBool,
    maximum_wait: std::time::Duration,
) {
    let deadline = tokio::time::Instant::now() + maximum_wait;
    while !readiness.load(std::sync::atomic::Ordering::Acquire)
        && tokio::time::Instant::now() < deadline
    {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    startup_phases::mark(startup_phases::Phase::DeferredWorkStarted);
}

#[tauri::command]
fn playlist_watcher_running(state: State<'_, AppState>) -> bool {
    let running = state
        .playlist_watcher
        .lock()
        .map(|state| {
            state
                .watcher
                .as_ref()
                .is_some_and(|watcher| watcher.is_running())
        })
        .unwrap_or(false);
    if std::env::var_os("BURRATA_PERF_TRACE").is_some() {
        eprintln!("[perf] playlist_sync.watcher_health running={running}");
    }
    running
}

#[tauri::command]
async fn sync_playlists(state: State<'_, AppState>) -> Result<playlist_sync::PlaylistSyncStatus> {
    let store = state.store.clone();
    let history = state.history.clone();
    tokio::task::spawn_blocking(move || {
        playlist_sync::force_sync_playlists_with_history(&store, &store.settings()?, &history)
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn import_local_playlist(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    path: String,
    refresh: Option<bool>,
) -> Result<playlist_files::LocalPlaylistImport> {
    let _library_write = state.store.try_library_write()?;
    let settings = state.store.settings()?;
    let existing = state
        .store
        .list_asset_paths()?
        .into_iter()
        .map(PathBuf::from)
        .collect::<std::collections::HashSet<_>>();
    for file in playlist_files::referenced_local_files(&settings, &path)? {
        app.asset_protocol_scope()
            .allow_file(&file)
            .map_err(|e| e.to_string())?;
        if existing.contains(&file) {
            continue;
        }
        let Ok(mut track) = media::inspect_local_file(&file, &settings).await else {
            continue;
        };
        track.provenance["readOnly"] = serde_json::json!(true);
        let hash = track
            .id
            .strip_prefix("local:")
            .unwrap_or(&track.id)
            .to_owned();
        let asset = LocalAsset {
            sample_rate: None,
            channels: None,
            bit_depth: None,
            duration_seconds: None,
            size_bytes: None,
            bitrate_origin: None,
            id: uuid::Uuid::new_v4().to_string(),
            recording_id: track.id.clone(),
            path: file.to_string_lossy().into_owned(),
            hash,
            source_codec: track.provenance["codec"]
                .as_str()
                .unwrap_or("unknown")
                .into(),
            final_codec: track.provenance["codec"]
                .as_str()
                .unwrap_or("unknown")
                .into(),
            source_bitrate: track.provenance["bitrateKbps"].as_f64(),
            final_bitrate: track.provenance["bitrateKbps"].as_f64(),
            processing: "external-readonly".into(),
            track,
        };
        state.store.save_asset(&asset)?;
    }
    if refresh.unwrap_or(false) {
        playlist_sync::refresh_discovered_playlist(&state.store, &settings, &path)
    } else {
        playlist_sync::import_discovered_playlist(&state.store, &settings, &path)
    }
}
#[tauri::command]
async fn get_playlist_preferences(
    state: State<'_, AppState>,
) -> Result<playlist_preferences::PlaylistPreferences> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || playlist_preferences::load(&store))
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
fn set_playlist_shortcut(
    state: State<'_, AppState>,
    slot: usize,
    collection_id: Option<String>,
) -> Result<playlist_preferences::PlaylistPreferences> {
    playlist_preferences::set_shortcut(&state.store, slot, collection_id)
}
#[tauri::command]
fn set_favorites_playlist(
    state: State<'_, AppState>,
    collection_id: String,
) -> Result<playlist_preferences::PlaylistPreferences> {
    playlist_preferences::set_favorites_playlist(&state.store, &collection_id)
}
#[tauri::command]
async fn set_favorite_membership(
    state: State<'_, AppState>,
    track: Track,
    liked: bool,
) -> Result<()> {
    let store = state.store.clone();
    let acquisition = state.acquisition.clone();
    tokio::task::spawn_blocking(move || {
        let _library_write = store.try_library_write()?;
        playlist_preferences::set_favorite_membership(&store, &track, liked)?;
        if liked {
            source_preparation::schedule(acquisition, vec![track]);
        }
        Ok(())
    })
    .await
    .map_err(|error| error.to_string())?
}
#[tauri::command]
fn set_playlist_shortcut_binding(
    state: State<'_, AppState>,
    slot: usize,
    binding: String,
) -> Result<playlist_preferences::PlaylistPreferences> {
    playlist_preferences::set_shortcut_binding(&state.store, slot, &binding)
}
#[tauri::command]
async fn get_playlist_mirror_options(
    state: State<'_, AppState>,
    collection_id: String,
) -> Result<playlist_mirror_options::PlaylistMirrorOptionsView> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        playlist_mirror_options::get_playlist_mirror_options(&store, &collection_id)
    })
    .await
    .map_err(|error| error.to_string())?
}
#[tauri::command]
fn set_playlist_mirror_options(
    state: State<'_, AppState>,
    collection_id: String,
    options: playlist_mirror_options::PlaylistMirrorOptions,
) -> Result<playlist_mirror_options::PlaylistMirrorOptionsView> {
    playlist_mirror_options::set_playlist_mirror_options(&state.store, &collection_id, options)
}
#[tauri::command]
async fn get_radio_song_track(
    state: State<'_, AppState>,
    station_id: String,
    metadata: radio::RadioTrackMetadata,
) -> Result<Track> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        let station = radio::get_radio_stations_saved(&store)?
            .into_iter()
            .find(|s| s.id == station_id)
            .ok_or("Radio station not found")?;
        if metadata.station_id != station.id {
            return Err("Station metadata does not match".into());
        }
        let mut track = playback_history::radio_song_track(&station, &metadata);
        if let Some(saved) = store.get_track(&track.id)? {
            track.favorite = saved.favorite;
            track.local_path = saved.local_path;
            track.local_availability = saved.local_availability;
            track.asset_id = saved.asset_id;
            track.duration_seconds = saved.duration_seconds;
            if track.isrc.is_none() {
                track.isrc = saved.isrc;
            }
            track.bpm = saved.bpm;
            track.key = saved.key;
            if track.artwork_url.is_none() {
                track.artwork_url = saved.artwork_url;
            }
        }
        Ok(track)
    })
    .await
    .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn get_radio_history_setting(state: State<'_, AppState>) -> Result<bool> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || playback_history::include_radio_songs_in_history(&store))
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
fn set_radio_history_setting(state: State<'_, AppState>, enabled: bool) -> Result<()> {
    playback_history::set_include_radio_songs_in_history(&state.store, enabled)
}
#[tauri::command]
fn record_radio_history(
    state: State<'_, AppState>,
    listening_session_id: String,
    occurrence_key: String,
    listened_at: String,
    station_id: String,
    metadata: radio::RadioTrackMetadata,
) -> Result<bool> {
    let station = radio::get_radio_stations_saved(&state.store)?
        .into_iter()
        .find(|s| s.id == station_id)
        .ok_or("Radio station not found")?;
    state.history.record_radio_occurrence(
        &state.store,
        &listening_session_id,
        &occurrence_key,
        &listened_at,
        &station,
        &metadata,
    )
}
#[tauri::command]
fn record_playback(
    state: State<'_, AppState>,
    session_id: String,
    provider: String,
    track: Track,
    chapter: Option<serde_json::Value>,
) -> Result<bool> {
    if state.store.get_track(&track.id)?.is_none() {
        state.store.cache_track(&track)?;
    }
    state
        .history
        .record_enriched(&state.store, &session_id, &provider, &track, chapter)
}
#[tauri::command]
async fn list_playback_history(
    state: State<'_, AppState>,
    limit: Option<u32>,
    offset: Option<u32>,
) -> Result<Vec<playback_history::PlaybackHistoryEntry>> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    let history = state.history.clone();
    tokio::task::spawn_blocking(move || {
        history.list_enriched(&store, limit.unwrap_or(100), offset.unwrap_or(0))
    })
    .await
    .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn search_playback_history(
    state: State<'_, AppState>,
    options: playback_history::PlaybackHistorySearchOptions,
) -> Result<playback_history::PlaybackHistoryPage> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    let history = state.history.clone();
    tokio::task::spawn_blocking(move || history.search(&store, options))
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn get_track_library_summary(
    state: State<'_, AppState>,
    track_id: String,
) -> Result<playback_history::TrackLibrarySummary> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    let history = state.history.clone();
    tokio::task::spawn_blocking(move || history.track_library_summary(&store, &track_id))
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
fn clear_playback_history(state: State<'_, AppState>) -> Result<()> {
    state.history.clear()
}
#[tauri::command]
fn save_audio_match(
    state: State<'_, AppState>,
    mut track: Track,
    mut candidate: Candidate,
) -> Result<Track> {
    if !matches!(candidate.provider.as_str(), "youtube" | "soundcloud") {
        return Err("Only public audio sources can be remembered".into());
    }
    acquisition::validate_source_url(&candidate.url, &candidate.provider)?;
    let mut url = url::Url::parse(&candidate.url).map_err(|_| "Invalid source URL")?;
    if candidate.provider == "youtube" {
        let id = if url.host_str() == Some("youtu.be") {
            url.path().trim_start_matches('/').to_owned()
        } else {
            url.query_pairs()
                .find(|(key, _)| key == "v")
                .map(|(_, value)| value.into_owned())
                .unwrap_or_default()
        };
        if id.is_empty() {
            return Err("Expected a YouTube video URL".into());
        }
        candidate.url = format!("https://www.youtube.com/watch?v={id}");
    } else {
        url.set_query(None);
        url.set_fragment(None);
        candidate.url = url.to_string();
    }
    if track.provenance["sourceKind"] == "audioSearch" {
        track.id = format!("{}:{}", track.provider, track.provider_id);
    }
    state.store.save_audio_match(&track, &candidate)
}
#[tauri::command]
async fn inspect_chapters(
    state: State<'_, AppState>,
    track: Track,
    candidate: Candidate,
) -> Result<Vec<Chapter>> {
    acquisition::inspect_chapters(&track, &candidate, &state.store.settings()?).await
}
#[tauri::command]
async fn enrich_chapters(state: State<'_, AppState>, candidate: Candidate) -> Result<Candidate> {
    Ok(state
        .artists
        .enrich_candidate_chapters(
            &candidate,
            &artist_credentials(state.connections.clone()).await?,
        )
        .await)
}
fn cached_artwork_path(directory: &Path, key: &str) -> Result<Option<PathBuf>> {
    Ok(artwork_cache::lookup_or_migrate(directory, key))
}

fn cache_artwork_bytes(app: &tauri::AppHandle, key: &str, bytes: &[u8]) -> Result<String> {
    let extension = media::artwork_extension(bytes)?;
    let directory = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("artwork");
    let target = artwork_cache::write(&directory, key, bytes, extension)?;
    app.asset_protocol_scope()
        .allow_file(&target)
        .map_err(|e| e.to_string())?;
    Ok(target.to_string_lossy().into_owned())
}

#[tauri::command]
async fn cache_artwork(app: tauri::AppHandle, url: String) -> Result<String> {
    let directory = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("artwork");
    let preferred = artwork_cache::preferred_source(&url);
    if preferred != url {
        let cached = cached_artwork_path(&directory, &preferred)?
            .and_then(|path| artwork_cache::read_regular_file_limited(&path, 8 * 1024 * 1024).ok())
            .filter(|bytes| media::artwork_extension(bytes).is_ok());
        let bytes = if cached.is_some() {
            cached
        } else {
            media::artwork(&Track {
                artwork_url: Some(preferred.clone()),
                ..Track::default()
            })
            .await
            .ok()
            .flatten()
        };
        if let Some(bytes) = bytes {
            cache_artwork_bytes(&app, &preferred, &bytes)?;
            // Refresh the original thumbnail key too: native system controls
            // and existing saved tracks continue to look up that original URL.
            return cache_artwork_bytes(&app, &url, &bytes);
        }
    }
    if let Some(path) = cached_artwork_path(&directory, &url)? {
        app.asset_protocol_scope()
            .allow_file(&path)
            .map_err(|e| e.to_string())?;
        return Ok(path.to_string_lossy().into_owned());
    }
    let bytes = media::artwork(&Track {
        artwork_url: Some(url.clone()),
        ..Track::default()
    })
    .await?
    .ok_or("No artwork")?;
    cache_artwork_bytes(&app, &url, &bytes)
}

#[tauri::command]
async fn cache_asset_artwork(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    asset_id: String,
) -> Result<Option<String>> {
    let asset = state
        .store
        .get_asset_by_id(&asset_id)?
        .ok_or("Registered audio asset not found")?;
    let Some(bytes) = media::embedded_artwork_for_asset(&asset).await? else {
        return Ok(None);
    };
    cache_artwork_bytes(&app, &format!("asset:{}:{}", asset.id, asset.hash), &bytes).map(Some)
}
fn slskd_connection(state: &AppState) -> Result<connections::SlskdConnection> {
    state
        .connections
        .slskd()?
        .ok_or_else(|| "Enable and configure Soulseek in Settings first".into())
}
#[tauri::command]
async fn get_slskd_shares(state: State<'_, AppState>) -> Result<serde_json::Value> {
    let config = slskd_connection(&state)?;
    let managed = slskd::is_managed_slskd_connection(&config.base_url, &config.downloads_path);
    let client = slskd::SlskdClient::new(&config.base_url, &config.api_key)?;
    let remote = client.shared_folders().await;
    let mut shares = remote.as_ref().cloned().unwrap_or_default();
    if managed {
        let managed_folders = slskd::list_managed_share_folders()?;
        slskd::associate_managed_share_ids(&mut shares, &managed_folders);
        for item in managed_folders {
            let remote_path = format!("/burrata-shares/{}", item.id);
            if let Some(share) = shares.iter_mut().find(|share| {
                share.id == item.id
                    || share.local_path == remote_path
                    || share.remote_path == remote_path
            }) {
                share.id = item.id;
                share.local_path = item.directory_path;
            } else {
                shares.push(slskd::SharedFolder {
                    id: item.id,
                    alias: item.alias,
                    local_path: item.directory_path,
                    remote_path,
                    files: 0,
                    directories: 0,
                    excluded: false,
                });
            }
        }
    }
    let guidance = if managed {
        "Folder changes restart the local Soulseek service and may interrupt transfers. Folders are mounted read-only."
    } else {
        "This service is managed outside Burrata. Add or remove shared folders in its slskd configuration, then restart it and rescan."
    };
    Ok(
        serde_json::json!({"managed":managed,"canEdit":managed && slskd::managed_share_controls_available(),"shares":shares,"guidance":guidance,"warning":remote.err()}),
    )
}
#[tauri::command]
async fn rescan_slskd_shares(state: State<'_, AppState>) -> Result<serde_json::Value> {
    let config = slskd_connection(&state)?;
    slskd::SlskdClient::new(&config.base_url, &config.api_key)?
        .rescan_shared_folders()
        .await?;
    get_slskd_shares(state).await
}
#[tauri::command]
async fn add_managed_slskd_share(
    state: State<'_, AppState>,
    directory_path: String,
) -> Result<serde_json::Value> {
    let config = slskd_connection(&state)?;
    if !slskd::is_managed_slskd_connection(&config.base_url, &config.downloads_path) {
        return Err(
            "Folder controls are available only for Burrata’s managed local Soulseek service"
                .into(),
        );
    }
    tauri::async_runtime::spawn_blocking(move || {
        slskd::add_managed_share_folder(&directory_path).map(|_| ())
    })
    .await
    .map_err(|e| e.to_string())??;
    get_slskd_shares(state).await
}
#[tauri::command]
async fn remove_managed_slskd_share(
    state: State<'_, AppState>,
    share_id: String,
) -> Result<serde_json::Value> {
    let config = slskd_connection(&state)?;
    if !slskd::is_managed_slskd_connection(&config.base_url, &config.downloads_path) {
        return Err(
            "Folder controls are available only for Burrata’s managed local Soulseek service"
                .into(),
        );
    }
    tauri::async_runtime::spawn_blocking(move || {
        slskd::remove_managed_share_folder(&share_id).map(|_| ())
    })
    .await
    .map_err(|e| e.to_string())??;
    get_slskd_shares(state).await
}

#[tauri::command]
async fn get_managed_slskd_download_settings(
    state: State<'_, AppState>,
) -> Result<managed_slskd_settings::ManagedDownloadSettingsState> {
    let settings = state.connections.settings()?.slskd;
    tauri::async_runtime::spawn_blocking(move || {
        managed_slskd_settings::state(&settings.base_url, &settings.downloads_path)
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn save_managed_slskd_download_settings(
    state: State<'_, AppState>,
    settings: managed_slskd_settings::ManagedDownloadSettings,
) -> Result<managed_slskd_settings::ManagedDownloadSettingsState> {
    let connection = state.connections.settings()?.slskd;
    tauri::async_runtime::spawn_blocking(move || {
        managed_slskd_settings::update(&connection.base_url, &connection.downloads_path, settings)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn test_connections(state: State<'_, AppState>) -> Result<serde_json::Value> {
    let mut results = Vec::new();
    let settings = state.connections.settings()?;
    if settings.slskd.enabled {
        let result = match state.connections.slskd() {
            Ok(Some(config)) => match slskd::SlskdClient::new(&config.base_url, &config.api_key) {
                Ok(client) => client.check_connection().await,
                Err(error) => Err(error),
            },
            Ok(None) => Err("slskd is not configured".into()),
            Err(error) => Err(error),
        };
        results.push(serde_json::json!({"provider":"slskd","available":result.is_ok(),"message":result.err().unwrap_or_else(|| "Connected; completed files will use the configured local folder.".into())}));
    }
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .user_agent("Burrata/0.1")
        .build()
        .map_err(|e| e.to_string())?;
    for (provider, enabled) in [
        ("discogs", settings.discogs_enabled),
        ("lastfm", settings.lastfm_enabled),
    ] {
        if !enabled {
            continue;
        }
        let result: Result<()> = async {
            let credential = state
                .connections
                .credential(provider)?
                .ok_or_else(|| format!("Configure a {provider} credential first"))?;
            let request = if provider == "discogs" {
                http.get("https://api.discogs.com/oauth/identity")
                    .header("Authorization", format!("Discogs token={credential}"))
            } else {
                http.get("https://ws.audioscrobbler.com/2.0/").query(&[
                    ("method", "artist.getInfo"),
                    ("artist", "Daft Punk"),
                    ("format", "json"),
                    ("api_key", credential.as_str()),
                ])
            };
            let response = request
                .send()
                .await
                .map_err(|_| format!("Could not reach {provider}; check the connection"))?;
            if !response.status().is_success() {
                return Err(format!(
                    "{provider} rejected the request (HTTP {})",
                    response.status().as_u16()
                ));
            }
            let body: serde_json::Value = response
                .json()
                .await
                .map_err(|_| format!("{provider} returned an invalid response"))?;
            if body.get("error").is_some() {
                return Err(format!("{provider} rejected the API key"));
            }
            Ok(())
        }
        .await;
        results.push(serde_json::json!({"provider":provider,"available":result.is_ok(),"message":result.err().unwrap_or_else(|| "Connected".into())}));
    }
    if results.is_empty() {
        results.push(serde_json::json!({"provider":"Sources","available":false,"message":"Enable and save a source connection first."}));
    }
    Ok(serde_json::Value::Array(results))
}

#[tauri::command]
async fn start_slskd_search(
    state: State<'_, AppState>,
    query: String,
) -> Result<serde_json::Value> {
    let id = state.acquisition.start_slskd_search(&query).await?;
    Ok(serde_json::json!({"id":id}))
}
#[tauri::command]
async fn get_slskd_search(
    state: State<'_, AppState>,
    search_id: String,
) -> Result<acquisition::SlskdSearchPoll> {
    state.acquisition.poll_slskd_search(&search_id).await
}
#[tauri::command]
async fn cancel_slskd_search(state: State<'_, AppState>, search_id: String) -> Result<()> {
    let id = discovery::soulseek_cancellation_id(&search_id)?;
    state.acquisition.cancel_slskd_search(&id).await
}

async fn artist_credentials(
    manager: Arc<connections::ConnectionManager>,
) -> Result<artists::ArtistCredentials> {
    tokio::task::spawn_blocking(move || {
        let settings = manager.settings()?;
        Ok(collect_artist_credentials(
            settings.discogs_enabled,
            settings.lastfm_enabled,
            |provider| manager.credential(provider),
        ))
    })
    .await
    .map_err(|e| e.to_string())?
}

fn collect_artist_credentials(
    discogs_enabled: bool,
    lastfm_enabled: bool,
    mut lookup: impl FnMut(&str) -> Result<Option<String>>,
) -> artists::ArtistCredentials {
    let mut warnings = Vec::new();
    let mut credential = |provider: &str, label: &str, enabled: bool, required: bool| {
        if !enabled {
            return None;
        }
        match lookup(provider) {
            Ok(Some(value)) => Some(value),
            Ok(None) if !required => None,
            Ok(None) | Err(_) => {
                warnings.push(format!(
                    "{label} credentials unavailable; check Connections settings."
                ));
                None
            }
        }
    };
    let discogs_token = credential("discogs", "Discogs", discogs_enabled, false);
    let lastfm_api_key = credential("lastfm", "Last.fm", lastfm_enabled, true);
    artists::ArtistCredentials {
        discogs_token,
        lastfm_api_key,
        warnings,
    }
}
#[tauri::command]
async fn search_artists(
    state: State<'_, AppState>,
    query: String,
    page: Option<u32>,
    page_size: Option<u32>,
) -> Result<artists::ArtistSearchPage> {
    let credentials = artist_credentials(state.connections.clone()).await?;
    search_artist_request(&state.artists, &credentials, &query, page, page_size).await
}

async fn search_artist_request(
    service: &artists::ArtistService,
    credentials: &artists::ArtistCredentials,
    query: &str,
    page: Option<u32>,
    page_size: Option<u32>,
) -> Result<artists::ArtistSearchPage> {
    // ArtistPage and ArtistService both use one-based pages. Incrementing here
    // skipped exact matches on page 1 and every other subsequent result page.
    service
        .search_artists(
            query,
            page.unwrap_or(1),
            page_size.unwrap_or(25),
            credentials,
        )
        .await
}
#[tauri::command]
async fn search_albums(
    state: State<'_, AppState>,
    query: String,
    page: Option<u32>,
    candidate_only: Option<bool>,
) -> Result<artists::AlbumSearchPage> {
    let credentials = artist_credentials(state.connections.clone()).await?;
    if candidate_only.unwrap_or(false) && page.unwrap_or(1) == 1 {
        state
            .artists
            .search_album_candidates(&query, &credentials)
            .await
    } else {
        state
            .artists
            .search_albums(&query, page.unwrap_or(1), &credentials)
            .await
    }
}

#[tauri::command]
async fn resolve_track_album(
    state: State<'_, AppState>,
    track: Track,
    request_id: Option<String>,
    spotify_only: Option<bool>,
) -> Result<album_navigation::AlbumResolution> {
    state
        .provider_reads
        .run(request_id, || async {
            tokio::time::timeout(std::time::Duration::from_secs(20), async {
                if spotify_only == Some(true) {
                    album_navigation::resolve_exact_spotify(&state, &track).await
                } else {
                    album_navigation::resolve(&state, &track).await
                }
            })
            .await
            .map_err(|_| "Album lookup timed out".to_owned())?
        })
        .await
}

#[tauri::command]
async fn get_cached_track_album(
    state: State<'_, AppState>,
    track: Track,
) -> Result<Option<album_navigation::AlbumResolution>> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || album_navigation::cached_lookup(&store, &track))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
fn remember_track_album_choice(
    state: State<'_, AppState>,
    track: Track,
    release: artists::ArtistRef,
) -> Result<()> {
    album_navigation::remember_choice(&state.store, &track, &release)
}

#[tauri::command]
async fn verify_spotify_album_membership(
    state: State<'_, AppState>,
    track: Track,
    album_id: String,
    request_id: Option<String>,
) -> Result<bool> {
    state
        .provider_reads
        .run(request_id, || async {
            tokio::time::timeout(std::time::Duration::from_secs(15), async {
                let mut page = state
                    .remote_playlists
                    .browse_album_tracks(&album_id, None)
                    .await?;
                let Some(total) = page.total.filter(|total| (1..=1000).contains(total)) else {
                    return Ok(false);
                };
                let account = page.account_id.clone();
                let title = page.album.title.clone();
                let artists = page.album.artists.clone();
                let mut tracks = Vec::new();
                let mut cursors = std::collections::HashSet::new();
                for _ in 0..20 {
                    if page.account_id != account
                        || page.album.id != album_id
                        || page.album.title != title
                        || page.album.artists != artists
                        || page.total != Some(total)
                        || page.album.total_tracks != Some(total)
                        || tracks.len() + page.tracks.len() > total
                    {
                        return Ok(false);
                    }
                    tracks.append(&mut page.tracks);
                    let Some(cursor) = page.next_cursor else {
                        return Ok(tracks.len() == total
                            && (album_navigation::recording_member(&track, &tracks)
                                || album_navigation::radio_album_member(
                                    &track, &title, None, &tracks,
                                )));
                    };
                    if !cursors.insert(cursor.clone()) {
                        return Ok(false);
                    }
                    page = state
                        .remote_playlists
                        .browse_album_tracks(&album_id, Some(&cursor))
                        .await?;
                }
                Ok(false)
            })
            .await
            .map_err(|_| "Spotify album verification timed out".to_owned())?
        })
        .await
}
async fn artist_catalog_credentials(
    state: &AppState,
    provider: &str,
) -> Result<artists::ArtistCredentials> {
    if matches!(
        provider,
        youtube_music::catalog::PROVIDER | bandcamp_artist_catalog::PROVIDER
    ) {
        return Ok(artists::ArtistCredentials::default());
    }
    artist_credentials(state.connections.clone()).await
}

#[tauri::command]
async fn get_artist_artwork(
    state: State<'_, AppState>,
    artist: artists::ArtistRef,
) -> Result<serde_json::Value> {
    if artist.provider == "spotify" {
        let image = state
            .remote_playlists
            .spotify_artist_artwork(&artist.id)
            .await?;
        return Ok(serde_json::json!({"imageUrl": image}));
    }
    let image = state
        .artists
        .get_artist_artwork(
            &artist,
            &artist_catalog_credentials(&state, &artist.provider).await?,
        )
        .await?;
    Ok(serde_json::json!({"imageUrl":image}))
}
#[tauri::command]
async fn get_lastfm_top_track_artwork(
    state: State<'_, AppState>,
    track: models::Track,
) -> Result<Option<String>> {
    let Some(key) = state.connections.credential("lastfm")? else {
        return Ok(None);
    };
    state.artists.lastfm_top_track_artwork(&track, &key).await
}
#[tauri::command]
async fn cached_spotify_artist_ref(
    state: State<'_, AppState>,
    artist_id: String,
) -> Result<Option<artists::ArtistRef>> {
    // Same JSON as the former synchronous `Option` reply; the store read
    // runs on the blocking pool so it cannot freeze the main thread.
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        artist_alias_discovery::cached_spotify_musicbrainz_artist(&store, &artist_id).map(|id| {
            artists::ArtistRef {
                provider: "musicbrainz".into(),
                id,
            }
        })
    })
    .await
    .map_err(|error| error.to_string())
}
#[tauri::command]
async fn catalog_artist_suggestions(
    state: State<'_, AppState>,
    provider: String,
    query: String,
    request_id: Option<String>,
) -> Result<Vec<catalog_artist_navigation::Suggestion>> {
    state
        .provider_reads
        .run(request_id, || {
            catalog_artist_navigation::suggestions(&state, &provider, &query)
        })
        .await
}

#[tauri::command]
async fn get_artist_overrides(
    state: State<'_, AppState>,
    artist: artists::ArtistRef,
) -> Result<storage::artist_links::Overrides> {
    state.store.artist_overrides(&artist)
}

#[tauri::command]
async fn set_artist_override(
    state: State<'_, AppState>,
    artist: artists::ArtistRef,
    target: artists::ArtistRef,
    decision: storage::artist_links::Decision,
) -> Result<storage::artist_links::Overrides> {
    state
        .store
        .set_artist_override(&artist, &target, decision)?;
    state.store.artist_overrides(&artist)
}

#[tauri::command]
async fn catalog_artist_corroborate(
    state: State<'_, AppState>,
    seed: catalog_artist_navigation::Seed,
    provider: String,
    request_id: Option<String>,
) -> Result<catalog_artist_corroboration::Resolution> {
    state
        .provider_reads
        .run(request_id, || {
            catalog_artist_navigation::resolve(&state, seed, provider)
        })
        .await
}

#[tauri::command]
async fn catalog_artist_crosswalk(
    state: State<'_, AppState>,
    artist: artists::ArtistRef,
    name: String,
) -> Result<Vec<artists::ArtistRef>> {
    let cached = if artist.provider == "spotify" {
        artist_alias_discovery::cached_spotify_musicbrainz_artist(&state.store, &artist.id)
    } else {
        None
    }
    .map(|id| artists::ArtistRef {
        provider: "musicbrainz".into(),
        id,
    })
    .or_else(|| catalog_artist_crosswalk::cached_musicbrainz(&state.store, &artist));
    let mut refs = if artist.provider == "musicbrainz" {
        vec![artist.clone()]
    } else if let Some(cached) = cached {
        vec![cached]
    } else {
        catalog_artist_crosswalk::lookup(&state.artists, &artist, &name).await
    };
    if let Some(mb) = refs.iter().find(|item| item.provider == "musicbrainz") {
        let mut links = state
            .artists
            .catalog_artist_identity_links(mb)
            .await
            .unwrap_or_default();
        let expanded = catalog_artist_crosswalk::expand_youtube_links(&links).await;
        links.extend(expanded);
        links.sort();
        links.dedup();
        if artist.provider != "musicbrainz" {
            if let Some(source_url) =
                catalog_artist_crosswalk::verified_relation_url(&artist, &links)
            {
                catalog_artist_crosswalk::cache_verified_musicbrainz(
                    &state.store,
                    &artist,
                    &mb.id,
                    &source_url,
                );
            }
        }
        for linked in catalog_artist_crosswalk::linked_artist_refs(&links) {
            if linked != artist && !refs.contains(&linked) {
                refs.push(linked);
            }
        }
    }
    if artist.provider == "musicbrainz" {
        refs.retain(|item| item != &artist);
    }
    Ok(refs)
}

#[tauri::command]
async fn catalog_search_verified_playback_links(
    state: State<'_, AppState>,
    tracks: Vec<models::Track>,
) -> Result<Vec<Option<String>>> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        let settings = store
            .playback_settings()
            .map_err(|error| error.to_string())?;
        let mut links = Vec::new();
        for requested in tracks.into_iter().take(64) {
            let link = (|| {
                let video = playback_sources::exact_search_mapping(&store, &requested, &settings)?;
                let saved = store.get_track(&requested.id).ok()??;
                let level = settings.matching_level;
                let requested_key =
                    playback_sources::recognition_request_fingerprint(&requested, level)?;
                if Some(requested_key)
                    != playback_sources::recognition_request_fingerprint(&saved, level)
                {
                    return None;
                }
                if saved.local_path.is_some() || saved.asset_id.is_some() {
                    return None;
                }
                store
                    .playback_source_is_unambiguous(&saved.id, &video)
                    .unwrap_or(false)
                    .then_some(video)
            })();
            links.push(link);
        }
        Ok(links)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn catalog_search_identity_links(
    state: State<'_, AppState>,
    artists: Vec<artists::ArtistRef>,
    expand_youtube: Option<bool>,
) -> Result<std::collections::BTreeMap<String, Vec<String>>> {
    let mut result = std::collections::BTreeMap::new();
    for artist in artists.into_iter().take(4) {
        let links = match state.artists.catalog_artist_identity_links(&artist).await {
            Ok(links) => Ok(links),
            Err(_) => state.artists.catalog_artist_identity_links(&artist).await,
        };
        let Ok(mut links) = links else { continue };
        if expand_youtube.unwrap_or(true) {
            let expanded = catalog_artist_crosswalk::expand_youtube_links(&links).await;
            links.extend(expanded);
        }
        links.sort();
        links.dedup();
        result.insert(format!("artist:musicbrainz:{}", artist.id), links);
    }
    Ok(result)
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogReleaseLinkRequest {
    #[serde(flatten)]
    release: artists::ArtistRef,
    source_url: String,
}

#[tauri::command]
async fn catalog_search_release_links(
    state: State<'_, AppState>,
    releases: Vec<CatalogReleaseLinkRequest>,
    request_id: Option<String>,
) -> Result<std::collections::BTreeMap<String, Vec<String>>> {
    state
        .provider_reads
        .run(request_id, || async {
            let mut result = std::collections::BTreeMap::new();
            for request in releases.into_iter().take(4) {
                let links = match state
                    .artists
                    .catalog_release_identity_links(&request.release, &request.source_url)
                    .await
                {
                    Ok(links) => Ok(links),
                    Err(_) => {
                        state
                            .artists
                            .catalog_release_identity_links(&request.release, &request.source_url)
                            .await
                    }
                };
                if let Ok(links) = links {
                    result.insert(
                        format!("{}:{}", request.release.provider, request.release.id),
                        links,
                    );
                }
            }
            Ok(result)
        })
        .await
}

#[tauri::command]
async fn resolve_bandcamp_artist_alias(
    state: State<'_, AppState>,
    url: String,
    request_id: Option<String>,
) -> Result<artists::ArtistRef> {
    state
        .provider_reads
        .run(request_id, || {
            bandcamp_artist_catalog::resolve_search_alias(&state.store, &url)
        })
        .await
}

#[derive(serde::Serialize)]
struct ArtistProfileError {
    code: &'static str,
    message: String,
}

fn artist_profile_error(provider: &str, message: String) -> ArtistProfileError {
    let unreadable = provider == "bandcamp"
        && matches!(
            message.as_str(),
            "Invalid Bandcamp artist listing URL"
                | "Bandcamp artist page exceeds the size limit"
                | "Bandcamp artist page has no unique band data"
                | "Bandcamp release page has no readable release data"
                | "Missing Bandcamp release ID"
                | "Missing Bandcamp release title"
                | "Missing Bandcamp band name"
                | "Bandcamp music grid is missing"
        );
    ArtistProfileError {
        code: if unreadable {
            "bandcamp_unreadable"
        } else {
            "artist_profile_failed"
        },
        message,
    }
}

#[tauri::command]
async fn get_artist_profile(
    state: State<'_, AppState>,
    artist: artists::ArtistRef,
    request_id: Option<String>,
) -> std::result::Result<artists::ArtistProfile, ArtistProfileError> {
    state
        .provider_reads
        .run(request_id, || async {
            state
                .artists
                .get_artist_profile(
                    &artist,
                    &artist_catalog_credentials(&state, &artist.provider).await?,
                )
                .await
        })
        .await
        .map_err(|message| artist_profile_error(&artist.provider, message))
}
#[tauri::command]
async fn get_artist_releases(
    state: State<'_, AppState>,
    artist: artists::ArtistRef,
    cursor: Option<String>,
) -> Result<artists::ArtistReleasePage> {
    state
        .artists
        .get_artist_releases(
            &artist,
            cursor.as_deref(),
            &artist_catalog_credentials(&state, &artist.provider).await?,
        )
        .await
}
#[tauri::command]
async fn get_artist_discography(
    state: State<'_, AppState>,
    artist: artists::ArtistRef,
    cursor: Option<String>,
    request_id: Option<String>,
) -> Result<artists::ArtistReleasePage> {
    state
        .provider_reads
        .run(request_id, || async {
            state
                .artists
                .get_artist_discography(
                    &artist,
                    cursor.as_deref(),
                    &artist_catalog_credentials(&state, &artist.provider).await?,
                )
                .await
        })
        .await
}
#[tauri::command]
async fn get_release_editions(
    state: State<'_, AppState>,
    release: artists::ArtistReleaseRef,
    artist: artists::ArtistRef,
    cursor: Option<String>,
) -> Result<artists::ArtistReleasePage> {
    state
        .artists
        .get_release_editions(
            &release,
            &artist,
            cursor.as_deref(),
            &artist_catalog_credentials(&state, &release.release.provider).await?,
        )
        .await
}
#[tauri::command]
async fn get_release_tracks(
    state: State<'_, AppState>,
    release: artists::ArtistReleaseRef,
    artist: Option<artists::ArtistRef>,
    request_id: Option<String>,
) -> Result<Vec<Track>> {
    let tracks = state
        .provider_reads
        .run(request_id, || async {
            if release.release.provider == "bandcamp" {
                collection_sources::get_bandcamp_release_tracks(
                    &release.source_url,
                    &release.release.id,
                )
                .await
            } else {
                state
                    .artists
                    .get_release_tracks_with_artist_hint(
                        &release,
                        artist.as_ref(),
                        &artist_catalog_credentials(&state, &release.release.provider).await?,
                    )
                    .await
            }
        })
        .await?;
    tracks
        .iter()
        .map(|track| state.store.cache_track(track))
        .collect()
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct SaveLibraryTracksResult {
    saved_count: usize,
    saved_track_ids: Vec<String>,
}

#[tauri::command]
async fn list_local_album_matches(
    state: State<'_, AppState>,
    local_album_id: String,
    query: Option<String>,
) -> Result<storage::local_albums::LocalAlbumMatchPage> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        store.local_album_matches(&local_album_id, query.as_deref().unwrap_or(""))
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn set_local_album_match(
    state: State<'_, AppState>,
    local_album_id: String,
    target_album_id: String,
    decision: String,
    token: Option<String>,
) -> Result<Option<storage::library::LibraryEntity>> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        let _permit = store.try_library_write()?;
        store.set_local_album_match(
            &local_album_id,
            &target_album_id,
            &decision,
            token.as_deref(),
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn get_library_entity(
    state: State<'_, AppState>,
    id: String,
    include_derived: Option<bool>,
) -> Result<Option<storage::library::LibraryEntity>> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        if include_derived == Some(true) {
            store.library_entity_status(&id)
        } else {
            store.library_saved_entity_status(&id)
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn get_library_track_membership(
    state: State<'_, AppState>,
    tracks: Vec<Track>,
) -> Result<Vec<String>> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.library_track_membership(&tracks))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn get_playlist_artwork(
    state: State<'_, AppState>,
    collection_ids: Vec<String>,
) -> Result<std::collections::HashMap<String, Vec<String>>> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.playlist_artwork(&collection_ids))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn list_library_entities(
    state: State<'_, AppState>,
    kind: String,
    artist_id: Option<String>,
    artist_grouping: Option<storage::library::ArtistGrouping>,
    query: Option<String>,
    source: Option<String>,
    added_from: Option<String>,
    year: Option<String>,
    sort: Option<String>,
    descending: Option<bool>,
    limit: usize,
    offset: usize,
) -> Result<storage::library::LibraryEntityPage> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        store.list_library_entities_by_source(
            &kind,
            artist_id.as_deref(),
            query.as_deref().unwrap_or(""),
            source.as_deref(),
            year.as_deref(),
            sort.as_deref().unwrap_or("name"),
            descending.unwrap_or(false),
            limit,
            offset,
            artist_grouping.unwrap_or_default(),
            added_from.as_deref(),
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn list_library_albums_for_track(
    state: State<'_, AppState>,
    listing_id: String,
) -> Result<Vec<storage::library::LibraryAlbumTarget>> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.list_library_albums_for_track(&listing_id))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn list_library_entity_tracks(
    state: State<'_, AppState>,
    id: String,
    family_listing_id: Option<String>,
    query: Option<String>,
    sort: Option<String>,
    descending: Option<bool>,
    availability: Option<String>,
    min_duration: Option<f64>,
    max_duration: Option<f64>,
    saved_only: Option<bool>,
    limit: usize,
    offset: usize,
) -> Result<storage::library::LibraryTrackPage> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        if let Some(listing_id) = family_listing_id.as_deref() {
            store.list_library_album_family_tracks(
                listing_id,
                query.as_deref().unwrap_or(""),
                sort.as_deref().unwrap_or("sourceOrder"),
                descending.unwrap_or(false),
                availability.as_deref().unwrap_or("all"),
                min_duration,
                max_duration,
                limit,
                offset,
            )
        } else {
            store.list_library_entity_tracks_with_scope(
                &id,
                query.as_deref().unwrap_or(""),
                sort.as_deref().unwrap_or("sourceOrder"),
                descending.unwrap_or(false),
                availability.as_deref().unwrap_or("all"),
                min_duration,
                max_duration,
                limit,
                offset,
                saved_only == Some(true),
            )
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn save_library_artist(
    state: State<'_, AppState>,
    entry: storage::library::LibraryEntity,
) -> Result<storage::library::LibraryEntity> {
    if entry.provider.as_deref() == Some("spotify") {
        if let Some(id) = entry.provider_id.as_deref() {
            if let Some(mbid) =
                artist_alias_discovery::cached_spotify_musicbrainz_artist(&state.store, id)
            {
                let _ = state.store.link_library_entities(
                    "artist",
                    "spotify",
                    id,
                    "musicbrainz",
                    &mbid,
                );
            }
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(8),
                state.artists.resolve_library_spotify_link("artist", id),
            )
            .await;
        }
    }
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        let _permit = store.try_library_write()?;
        store.save_library_artist(entry)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn remove_library_entity_save(state: State<'_, AppState>, id: String) -> Result<()> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        let _permit = store.try_library_write()?;
        store.remove_library_entity_save(&id)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn save_library_album(
    state: State<'_, AppState>,
    entry: storage::library::LibraryEntity,
    tracks: Vec<Track>,
    expected_count: usize,
) -> Result<storage::library::LibraryEntity> {
    if entry.provider.as_deref() == Some("spotify") {
        if let Some(id) = entry.provider_id.as_deref() {
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(8),
                state.artists.resolve_library_spotify_link("album", id),
            )
            .await;
        }
    }
    let store = state.store.clone();
    let to_prepare = tracks.clone();
    let saved = tokio::task::spawn_blocking(move || {
        let _permit = store.try_library_write()?;
        store.save_library_album(entry, tracks, expected_count)
    })
    .await
    .map_err(|e| e.to_string())??;
    source_preparation::schedule(state.acquisition.clone(), to_prepare);
    Ok(saved)
}

#[tauri::command]
async fn save_library_tracks(
    state: State<'_, AppState>,
    tracks: Vec<Track>,
) -> Result<SaveLibraryTracksResult> {
    let store = state.store.clone();
    let to_prepare = tracks.clone();
    let saved_track_ids = tokio::task::spawn_blocking(move || store.save_library_tracks(&tracks))
        .await
        .map_err(|error| error.to_string())??;
    source_preparation::schedule(state.acquisition.clone(), to_prepare);
    Ok(SaveLibraryTracksResult {
        saved_count: saved_track_ids.len(),
        saved_track_ids,
    })
}

#[tauri::command]
fn set_now_playing_fullscreen(window: tauri::WebviewWindow, fullscreen: bool) -> Result<bool> {
    let previous = window.is_fullscreen().map_err(|error| error.to_string())?;
    if previous != fullscreen {
        window
            .set_fullscreen(fullscreen)
            .map_err(|error| error.to_string())?;
    }
    Ok(previous)
}

#[tauri::command]
async fn get_artist_top_tracks(
    state: State<'_, AppState>,
    artist: artists::ArtistRef,
    cursor: Option<String>,
) -> Result<artists::ArtistTrackPage> {
    youtube_music::catalog::artist_top_tracks(&state.store, &artist, cursor.as_deref()).await
}

#[tauri::command]
async fn get_artist_tracks(
    state: State<'_, AppState>,
    artist: artists::ArtistRef,
    cursor: Option<String>,
    query: Option<String>,
) -> Result<artists::ArtistTrackPage> {
    if let Some(query) = query {
        return state
            .artists
            .search_artist_tracks(&artist, cursor.as_deref(), &query)
            .await;
    }
    state
        .artists
        .get_artist_tracks(
            &artist,
            cursor.as_deref(),
            &artist_catalog_credentials(&state, &artist.provider).await?,
        )
        .await
}
#[tauri::command]
async fn get_artist_collaborations(
    state: State<'_, AppState>,
    artist: artists::ArtistRef,
    cursor: Option<String>,
) -> Result<artists::ArtistCollaborationPage> {
    state
        .artists
        .get_artist_collaborations(
            &artist,
            cursor.as_deref(),
            &artist_catalog_credentials(&state, &artist.provider).await?,
        )
        .await
}
#[tauri::command]
async fn get_musicbrainz_recording_credits(
    state: State<'_, AppState>,
    recording_id: String,
) -> Result<serde_json::Value> {
    state
        .artists
        .musicbrainz_recording_credits(&recording_id)
        .await
}
#[tauri::command]
async fn resolve_classical_work_composer(
    state: State<'_, AppState>,
    composer: String,
    title: String,
    catalogue: Option<String>,
) -> Result<Option<String>> {
    state
        .artists
        .resolve_classical_work_composer(&composer, &title, catalogue.as_deref())
        .await
}
#[tauri::command]
async fn resolve_recording_metadata(
    state: State<'_, AppState>,
    track: Track,
    release_ref: Option<artists::ArtistReleaseRef>,
    recording_ref: Option<artists::ArtistRef>,
) -> Result<metadata::MetadataReview> {
    state
        .artists
        .resolve_recording_metadata(
            &track,
            release_ref.as_ref(),
            recording_ref.as_ref(),
            &artist_credentials(state.connections.clone()).await?,
        )
        .await
}
#[tauri::command]
fn analyze_local_assets(
    state: State<'_, AppState>,
    asset_ids: Option<Vec<String>>,
    force: Option<bool>,
) -> Result<serde_json::Value> {
    Ok(serde_json::json!({"queued":state.analysis.queue(asset_ids, force.unwrap_or(false))?}))
}
#[tauri::command]
async fn get_analysis_status(state: State<'_, AppState>) -> Result<Vec<serde_json::Value>> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let analysis = state.analysis.clone();
    tokio::task::spawn_blocking(move || analysis.status())
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
fn start_selected_asset_analysis(
    state: State<'_, AppState>,
    asset_ids: Vec<String>,
    fields: std::collections::BTreeSet<stream_analysis::AnalysisMetric>,
) -> Result<analysis_selection::SelectedAssetAnalysisJob> {
    state
        .analysis_selection_jobs
        .start(state.store.clone(), asset_ids, fields)
}

#[tauri::command]
fn get_selected_asset_analysis(
    state: State<'_, AppState>,
    job_id: String,
) -> Result<analysis_selection::SelectedAssetAnalysisJob> {
    state.analysis_selection_jobs.get(&job_id)
}

#[tauri::command]
fn cancel_selected_asset_analysis(state: State<'_, AppState>, job_id: String) -> Result<()> {
    state.analysis_selection_jobs.cancel(&job_id)
}

#[tauri::command]
async fn apply_selected_asset_analysis(
    state: State<'_, AppState>,
    job_id: String,
    asset_id: String,
    selection: stream_analysis::ApplyAnalysisSelection,
) -> Result<Track> {
    let _writer_lease = state.store.try_library_write()?;
    state
        .analysis_selection_jobs
        .apply(&state.store, &job_id, &asset_id, &selection)
        .await
}

#[tauri::command]
fn start_selected_stream_analysis(
    state: State<'_, AppState>,
    track_ids: Vec<String>,
    fields: std::collections::BTreeSet<stream_analysis::AnalysisMetric>,
) -> Result<analysis_stream_selection::SelectedStreamAnalysisJob> {
    state.stream_analysis_selection_jobs.start(
        state.store.clone(),
        state.acquisition.clone(),
        state.playback.observed_analysis_manager(),
        track_ids,
        fields,
    )
}

#[tauri::command]
fn start_stream_media_analysis(
    state: State<'_, AppState>,
    track: analysis_stream_selection::StreamMediaTrackContext,
    provider: String,
    source_id: String,
    duration_seconds: f64,
    audio_variant: Option<stream_analysis::StreamAudioVariant>,
    automatic: Option<bool>,
    webview_generation: Option<u64>,
) -> Result<analysis_stream_selection::SelectedStreamAnalysisJob> {
    restore_work_policy::ensure_stream_media_analysis_allowed(
        &state.store,
        automatic.unwrap_or(false),
    )?;
    let selected_candidate = if let Some(generation) = webview_generation {
        let gate = state
            .playback_resolution
            .lock()
            .map_err(|_| "Playback resolver unavailable")?;
        active_stream_candidate_for_context(
            &gate,
            generation,
            &track,
            duration_seconds,
            &provider,
            &source_id,
        )?
    } else {
        None
    };
    state.stream_analysis_selection_jobs.start_media_analysis(
        state.store.clone(),
        state.acquisition.clone(),
        state.playback.observed_analysis_manager(),
        analysis_stream_selection::SelectedStreamMediaAnalysisRequest {
            track,
            provider,
            source_id,
            duration_seconds,
            audio_variant,
            webview_generation,
        },
        selected_candidate,
    )
}

#[tauri::command]
fn get_cached_stream_media_analysis(
    state: State<'_, AppState>,
    track: analysis_stream_selection::StreamMediaTrackContext,
    provider: String,
    source_id: String,
    duration_seconds: f64,
    audio_variant: Option<stream_analysis::StreamAudioVariant>,
) -> Result<Option<stream_analysis::WholeTrackAnalysis>> {
    let track = {
        let gate = state
            .playback_resolution
            .lock()
            .map_err(|_| "Playback resolver unavailable")?;
        stream_media_cache_lookup_track(&gate, &track, duration_seconds, &provider, &source_id)?
    };
    Ok(state
        .playback
        .observed_analysis_manager()
        .cached_stream_media(
            &track,
            &provider,
            &source_id,
            duration_seconds,
            audio_variant.as_ref(),
        ))
}

#[tauri::command]
fn get_selected_stream_analysis(
    state: State<'_, AppState>,
    job_id: String,
) -> Result<analysis_stream_selection::SelectedStreamAnalysisJob> {
    state.stream_analysis_selection_jobs.get(&job_id)
}

#[tauri::command]
fn cancel_selected_stream_analysis(state: State<'_, AppState>, job_id: String) -> Result<()> {
    state.stream_analysis_selection_jobs.cancel(&job_id)
}

#[tauri::command]
async fn apply_selected_stream_analysis(
    state: State<'_, AppState>,
    job_id: String,
    track_id: String,
    selection: stream_analysis::ApplyAnalysisSelection,
) -> Result<Track> {
    let _writer_lease = state.store.try_library_write()?;
    state
        .stream_analysis_selection_jobs
        .apply(&state.store, &job_id, &track_id, &selection)
        .await
}

#[derive(Default)]
struct PlaybackResolutionGate {
    generation: u64,
    active: Option<(u64, tokio::sync::watch::Sender<bool>)>,
    resolved_stream_source: Option<ResolvedStreamSourceBinding>,
    stream_source_cancelled: bool,
    crossfade_pending: Option<CrossfadeSourceBinding>,
    crossfade_rollback: Option<CrossfadeRollback>,
}

struct CrossfadeSourceBinding {
    lease_id: String,
    generation: u64,
    track: Track,
    source: crate::native_output::AudioSource,
    candidate: Option<Candidate>,
    local: bool,
}
struct CrossfadeRollback {
    lease_id: String,
    generation: u64,
    stream_source: Option<ResolvedStreamSourceBinding>,
    identification: Option<webview_identification::RegisteredSource>,
}

#[derive(Clone)]
struct ResolvedStreamSourceBinding {
    generation: u64,
    track_id: String,
    recording_identity: String,
    candidate: crate::models::Candidate,
}

impl PlaybackResolutionGate {
    fn begin(
        &mut self,
        generation: u64,
    ) -> Result<(
        tokio::sync::watch::Sender<bool>,
        tokio::sync::watch::Receiver<bool>,
    )> {
        if generation < self.generation {
            return Err("Playback request was superseded".into());
        }
        if let Some((_, previous)) = self.active.take() {
            previous.send_replace(true);
        }
        self.resolved_stream_source = None;
        self.crossfade_pending = None;
        self.crossfade_rollback = None;
        self.stream_source_cancelled = false;
        self.generation = generation;
        let (sender, receiver) = tokio::sync::watch::channel(false);
        self.active = Some((generation, sender.clone()));
        Ok((sender, receiver))
    }

    fn cancel_older_than(&mut self, generation: u64) {
        if generation <= self.generation {
            return;
        }
        self.generation = generation;
        self.resolved_stream_source = None;
        self.crossfade_pending = None;
        self.crossfade_rollback = None;
        self.stream_source_cancelled = true;
        if self
            .active
            .as_ref()
            .is_some_and(|(active_generation, _)| *active_generation < generation)
        {
            if let Some((_, sender)) = self.active.take() {
                sender.send_replace(true);
            }
        }
    }

    fn cancel_for_provider_session_change(&mut self) -> u64 {
        if let Some((_, stop)) = self.active.take() {
            stop.send_replace(true);
        }
        self.resolved_stream_source = None;
        self.crossfade_pending = None;
        self.crossfade_rollback = None;
        self.stream_source_cancelled = true;
        // Return the relay fence without consuming the frontend's next request.
        self.generation.saturating_add(1)
    }

    fn has_current_resolution(&self) -> bool {
        self.active.is_some()
    }

    fn stream_candidate_for(
        &self,
        generation: u64,
        track_id: &str,
        recording_identity: Option<&str>,
        provider: &str,
        source_id: &str,
    ) -> Option<crate::models::Candidate> {
        let binding = self.resolved_stream_source.as_ref()?;
        (!self.stream_source_cancelled
            && binding.generation == generation
            && binding.track_id == track_id
            && recording_identity == Some(binding.recording_identity.as_str())
            && binding.candidate.provider == provider
            && binding.candidate.id == source_id)
            .then(|| binding.candidate.clone())
    }

    fn stream_candidate_rejection_reason(
        &self,
        generation: u64,
        track_id: &str,
        recording_identity: Option<&str>,
        provider: &str,
        source_id: &str,
    ) -> &'static str {
        if self.stream_source_cancelled {
            return "active YouTube source lease was cancelled";
        }
        let Some(binding) = self.resolved_stream_source.as_ref() else {
            return "no active YouTube source binding";
        };
        if binding.generation != generation || self.generation != generation {
            return "active YouTube source generation does not match";
        }
        if binding.track_id != track_id {
            return "active YouTube source track ID does not match";
        }
        if recording_identity != Some(binding.recording_identity.as_str()) {
            return "active YouTube recording context does not match";
        }
        if binding.candidate.provider != provider {
            return "active YouTube source provider does not match";
        }
        if binding.candidate.id != source_id {
            return "active YouTube source ID does not match";
        }
        "active YouTube source binding is unavailable"
    }

    fn finish(&mut self, generation: u64, sender: &tokio::sync::watch::Sender<bool>) {
        if self
            .active
            .as_ref()
            .is_some_and(|(active_generation, active_sender)| {
                *active_generation == generation && active_sender.same_channel(sender)
            })
        {
            self.active.take();
        }
    }
}

async fn run_after_foreground_idle<T>(
    playback_resolution: &Arc<std::sync::Mutex<PlaybackResolutionGate>>,
    playback_updates: &mut tokio::sync::watch::Receiver<serde_json::Value>,
    operation: impl FnOnce() -> T,
) -> T {
    loop {
        let resolution_active = playback_resolution
            .lock()
            .map(|gate| gate.has_current_resolution())
            .unwrap_or(true);
        let foreground_active = resolution_active || {
            let snapshot = playback_updates.borrow();
            snapshot
                .get("status")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|status| matches!(status, "resolving" | "buffering" | "playing"))
        };
        if !foreground_active {
            return operation();
        }
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    }
}

#[cfg(test)]
mod foreground_idle_maintenance_tests {
    use super::*;
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, Ordering};

    async fn poll_once_pending<F: Future>(mut future: Pin<&mut F>) {
        std::future::poll_fn(|context| {
            assert!(future.as_mut().poll(context).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
    }

    #[tokio::test]
    async fn maintenance_waits_for_resolution_and_then_runs_when_idle() {
        let gate = Arc::new(std::sync::Mutex::new(PlaybackResolutionGate::default()));
        let (stop, _cancelled) = gate.lock().unwrap().begin(1).unwrap();
        let (_playback_tx, mut playback_updates) = tokio::sync::watch::channel(serde_json::json!({
            "status": "idle"
        }));
        let ran = Arc::new(AtomicBool::new(false));
        let ran_by_job = ran.clone();
        let gate_for_job = gate.clone();

        let mut job = Box::pin(async move {
            run_after_foreground_idle(&gate_for_job, &mut playback_updates, move || {
                ran_by_job.store(true, Ordering::SeqCst);
            })
            .await;
        });

        poll_once_pending(job.as_mut()).await;
        assert!(
            !ran.load(Ordering::SeqCst),
            "selection must wait for active resolution"
        );
        gate.lock().unwrap().finish(1, &stop);
        job.await;
        assert!(
            ran.load(Ordering::SeqCst),
            "selection proceeds after resolution becomes idle"
        );
    }

    #[tokio::test]
    async fn maintenance_waits_for_foreground_playback_status_to_become_idle() {
        for status in ["resolving", "buffering", "playing"] {
            let gate = Arc::new(std::sync::Mutex::new(PlaybackResolutionGate::default()));
            let (playback_tx, mut playback_updates) =
                tokio::sync::watch::channel(serde_json::json!({ "status": status }));
            let ran = Arc::new(AtomicBool::new(false));
            let ran_by_job = ran.clone();
            let gate_for_job = gate.clone();

            let mut job = Box::pin(async move {
                run_after_foreground_idle(&gate_for_job, &mut playback_updates, move || {
                    ran_by_job.store(true, Ordering::SeqCst);
                })
                .await;
            });

            poll_once_pending(job.as_mut()).await;
            assert!(
                !ran.load(Ordering::SeqCst),
                "selection must wait while playback status is {status}"
            );
            playback_tx
                .send(serde_json::json!({ "status": "idle" }))
                .unwrap();
            job.await;
            assert!(
                ran.load(Ordering::SeqCst),
                "selection proceeds after {status} becomes idle"
            );
        }

        let gate = Arc::new(std::sync::Mutex::new(PlaybackResolutionGate::default()));
        let (_playback_tx, mut playback_updates) =
            tokio::sync::watch::channel(serde_json::json!({ "status": "paused" }));
        let ran = Arc::new(AtomicBool::new(false));
        let ran_by_job = ran.clone();
        run_after_foreground_idle(&gate, &mut playback_updates, move || {
            ran_by_job.store(true, Ordering::SeqCst);
        })
        .await;
        assert!(
            ran.load(Ordering::SeqCst),
            "paused playback is treated as idle"
        );
    }

    #[tokio::test]
    async fn dropping_waiting_maintenance_does_not_start_selection() {
        let gate = Arc::new(std::sync::Mutex::new(PlaybackResolutionGate::default()));
        let (_stop, _cancelled) = gate.lock().unwrap().begin(1).unwrap();
        let (_playback_tx, mut playback_updates) = tokio::sync::watch::channel(serde_json::json!({
            "status": "idle"
        }));
        let ran = Arc::new(AtomicBool::new(false));
        let ran_by_job = ran.clone();
        let gate_for_job = gate.clone();

        let mut job = Box::pin(async move {
            run_after_foreground_idle(&gate_for_job, &mut playback_updates, move || {
                ran_by_job.store(true, Ordering::SeqCst);
            })
            .await;
        });

        poll_once_pending(job.as_mut()).await;
        assert!(
            !ran.load(Ordering::SeqCst),
            "selection must not start before the gate clears"
        );
        drop(job);
        assert!(
            !ran.load(Ordering::SeqCst),
            "dropping the waiter must not start selection"
        );
    }
}

async fn resolve_with_playback_budget<T>(
    budget: std::time::Duration,
    stop: &tokio::sync::watch::Sender<bool>,
    future: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    tokio::pin!(future);
    tokio::select! {
        biased;
        result = &mut future => result,
        _ = tokio::time::sleep(budget) => {
            // Notify nested searches/extractors before their future is dropped.
            stop.send_replace(true);
            Err("Audio lookup exceeded the remaining playback startup budget".into())
        }
    }
}

async fn resolve_with_shared_playback_deadline<T>(
    deadline: playback_sources::PlaybackDeadline,
    stop: &tokio::sync::watch::Sender<bool>,
    cancel: &tokio::sync::watch::Receiver<bool>,
    mut future: std::pin::Pin<Box<impl std::future::Future<Output = Result<T>>>>,
) -> Result<T> {
    let (result, deadline_branch) = tokio::select! {
        biased;
        _ = playback_sources::wait_for_cancellation(cancel.clone()) => {
            (Err("Cancelled".into()), false)
        },
        result = &mut future => (result, false),
        _ = tokio::time::sleep_until(deadline.instant()) => {
            (Err("Audio lookup exceeded the remaining playback startup budget".into()), true)
        }
    };
    // Drop the owned resolver before sending timer-generated cancellation.
    // Resolution trace Drop can then distinguish deadline expiry from a real
    // caller cancellation. Resource Drop cleanup runs before we return too.
    drop(future);
    if deadline_branch {
        stop.send_replace(true);
        result
    } else if *cancel.borrow() {
        Err("Cancelled".into())
    } else if deadline.remaining().is_zero() {
        stop.send_replace(true);
        Err("Audio lookup exceeded the remaining playback startup budget".into())
    } else {
        result
    }
}

#[derive(Default)]
struct SortAvailabilityBackfillControl {
    running: bool,
    requested: bool,
    stopped: bool,
}

impl SortAvailabilityBackfillControl {
    fn request(&mut self) -> bool {
        if self.stopped {
            return false;
        }
        self.requested = true;
        if self.running {
            false
        } else {
            self.running = true;
            true
        }
    }

    fn begin_batch(&mut self) {
        // Requests made before this batch are represented by its pending check.
        // A request arriving during the batch remains set for the zero-work race.
        self.requested = false;
    }

    fn finish_batch(&mut self, pending_rows_may_remain: bool) -> bool {
        if self.stopped {
            self.running = false;
            return false;
        }
        if pending_rows_may_remain || self.requested {
            self.requested = false;
            return true;
        }
        self.running = false;
        false
    }

    fn fail(&mut self) -> bool {
        if self.stopped {
            self.running = false;
            return false;
        }
        if self.requested {
            self.requested = false;
            return true;
        }
        self.running = false;
        false
    }

    fn stop(&mut self) {
        self.stopped = true;
        self.running = false;
        self.requested = false;
    }
}

async fn wait_for_first_sort_backfill(
    first_wait: &tokio::sync::OnceCell<()>,
    readiness: &std::sync::atomic::AtomicBool,
    maximum_wait: std::time::Duration,
) {
    first_wait
        .get_or_init(|| wait_for_startup_readiness_or_timeout(readiness, maximum_wait))
        .await;
}

struct SortAvailabilityBackfill {
    store: Arc<Store>,
    playback: Arc<playback::PlaybackService>,
    app: tauri::AppHandle,
    control: std::sync::Mutex<SortAvailabilityBackfillControl>,
    playback_resolution: Arc<std::sync::Mutex<PlaybackResolutionGate>>,
    stopped: std::sync::atomic::AtomicBool,
    startup_readiness: Arc<std::sync::atomic::AtomicBool>,
    startup_wait: tokio::sync::OnceCell<()>,
}

impl SortAvailabilityBackfill {
    fn new(
        store: Arc<Store>,
        playback: Arc<playback::PlaybackService>,
        playback_resolution: Arc<std::sync::Mutex<PlaybackResolutionGate>>,
        app: tauri::AppHandle,
        startup_readiness: Arc<std::sync::atomic::AtomicBool>,
    ) -> Self {
        Self {
            store,
            playback,
            app,
            control: std::sync::Mutex::new(SortAvailabilityBackfillControl::default()),
            playback_resolution,
            stopped: std::sync::atomic::AtomicBool::new(false),
            startup_readiness,
            startup_wait: tokio::sync::OnceCell::new(),
        }
    }

    fn request(self: &Arc<Self>) {
        let should_start = self
            .control
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .request();
        if should_start {
            let worker = self.clone();
            tauri::async_runtime::spawn(async move { worker.run().await });
        }
    }

    fn stop(&self) {
        self.stopped
            .store(true, std::sync::atomic::Ordering::Release);
        self.control
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .stop();
    }

    async fn run(self: Arc<Self>) {
        // First-page requests can also start this worker. Serve their pending
        // availability state without starting a projection write during boot.
        wait_for_first_sort_backfill(
            &self.startup_wait,
            &self.startup_readiness,
            STARTUP_READINESS_TIMEOUT,
        )
        .await;

        loop {
            if self.stopped.load(std::sync::atomic::Ordering::Acquire) {
                self.control
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .fail();
                return;
            }

            let webview_resolution_active = self
                .playback_resolution
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .has_current_resolution();
            let native_startup_pending = {
                let playback_updates = self.playback.subscribe();
                let playback_snapshot = playback_updates.borrow();
                let playback_status = playback_snapshot["status"].as_str().unwrap_or_default();
                playback_status == "resolving"
                    || (playback_status == "buffering"
                        && playback_snapshot["diagnostics"]["firstAudioMs"].is_null())
            };
            if webview_resolution_active || native_startup_pending {
                // Keep library work out of native or WebView playback startup.
                // Read live state again after a short yield instead of delaying
                // unrelated steady-state buffering or playback. The subscribed
                // playback value omits queue rows, unlike snapshot().
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                continue;
            }

            self.control
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .begin_batch();
            if self.stopped.load(std::sync::atomic::Ordering::Acquire) {
                self.control
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .fail();
                return;
            }

            let store = self.store.clone();
            let result =
                tokio::task::spawn_blocking(move || store.backfill_sort_availability_batch(250))
                    .await;
            let updated = match result {
                Ok(Ok(updated)) => updated,
                // A failed batch is left pending. A later explicit first-page
                // request can retry it; never spin on a persistent Store error.
                _ => {
                    let retry_requested = self
                        .control
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .fail();
                    if retry_requested && !self.stopped.load(std::sync::atomic::Ordering::Acquire) {
                        // Retry only because a caller explicitly requested while
                        // the failed batch was active; failures alone never spin.
                        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                        continue;
                    }
                    return;
                }
            };

            if self.stopped.load(std::sync::atomic::Ordering::Acquire) {
                self.control
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .fail();
                return;
            }

            let more = self
                .control
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .finish_batch(updated != 0);
            if !more {
                if !self.stopped.load(std::sync::atomic::Ordering::Acquire) {
                    let _ = self.app.emit(
                        "sort-availability-updated",
                        serde_json::json!({"status": "ready"}),
                    );
                }
                return;
            }

            // Each transaction releases the Store lock before yielding, so
            // interactive reads and playback setup get a chance between batches.
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }
}

pub(crate) struct AppState {
    organize_download_jobs: Arc<media::organize::OrganizeJobs>,
    discovery: Arc<discovery::DiscoveryService>,
    autotag: Arc<autotag::AutoTagger>,
    store: Arc<Store>,
    _profile_lock: backup_manager::ProfileLock,
    _armed_playback_session: Option<backup_manager::ArmedSession>,
    #[cfg(target_os = "linux")]
    qualified_recovery: bool,
    #[cfg(target_os = "linux")]
    staged_recovery_restart: std::sync::Mutex<Option<StagedRecoveryRestart>>,
    profile_dir: PathBuf,
    factory_reset_freeze: Arc<std::sync::Mutex<Option<storage::RestorePermit>>>,
    backup_manager: Arc<backup_manager::BackupManager>,
    import_drops: Arc<import_drop::ImportDropRegistry>,
    directory_browser: directory_browser::DirectoryBrowser,
    automation: Arc<automation::AutomationService>,
    playback: Arc<playback::PlaybackService>,
    _system_media: Option<system_media::SystemMediaService>,
    #[cfg(target_os = "linux")]
    _mpris: Option<mpris::MprisService>,
    local_audio: Arc<local_audio::LocalAudioManager>,
    subsonic: Arc<subsonic::Service>,
    jellyfin: Arc<subsonic::Service>,
    webview_audio_transport: Arc<webview_audio_transport::WebviewAudioTransport>,
    webview_audio_transcoder: Arc<webview_audio_transcode::WebviewAudioTranscoder>,
    acquisition: Arc<AcquisitionManager>,
    diagnostics: Arc<std::sync::Mutex<Vec<String>>>,
    browser: Arc<browser_bridge::BrowserBridge>,
    pub(crate) managed_provider_session: Arc<managed_provider_session::ManagedProviderSession>,
    playback_provider_session_status:
        std::sync::Mutex<managed_provider_session::ManagedProviderSessionStatus>,
    remote_playlists: Arc<remote_playlists::RemotePlaylistService>,
    preview_warmup_cancel: std::sync::Mutex<Option<tokio::sync::watch::Sender<bool>>>,
    playback_resolution: Arc<std::sync::Mutex<PlaybackResolutionGate>>,
    startup_readiness: Arc<std::sync::atomic::AtomicBool>,
    webview_identification: webview_identification::WebViewIdentification,
    connections: Arc<connections::ConnectionManager>,
    artists: Arc<artists::ArtistService>,
    analysis: Arc<analysis::AnalysisManager>,
    analysis_selection_jobs: Arc<analysis_selection::AnalysisSelectionJobs>,
    stream_analysis_selection_jobs: Arc<analysis_stream_selection::SelectedStreamAnalysisJobs>,
    loudness_analysis_jobs: Arc<loudness_manager::LoudnessAnalysisJobs>,
    waveform_analysis_jobs: Arc<waveform_analysis::WaveformAnalysisJobs>,
    history: Arc<playback_history::PlaybackHistory>,
    playlist_watcher: Arc<std::sync::Mutex<StartupPlaylistWatcher>>,
    provider_reads: Arc<provider_read_requests::ProviderReadRequests>,
    sort_availability_backfill: Arc<SortAvailabilityBackfill>,
    backup_frontend_preference_session_id: String,
}

#[cfg(test)]
mod sort_availability_backfill_control_tests {
    use super::{wait_for_first_sort_backfill, SortAvailabilityBackfillControl};
    use std::{sync::atomic::AtomicBool, time::Duration};

    #[tokio::test]
    async fn sort_availability_startup_fallback_releases_first_batch_once() {
        let readiness = AtomicBool::new(false);
        let first_wait = tokio::sync::OnceCell::new();
        wait_for_first_sort_backfill(&first_wait, &readiness, Duration::ZERO).await;

        // Later work can start even if frontend readiness never arrives.
        futures_util::FutureExt::now_or_never(wait_for_first_sort_backfill(
            &first_wait,
            &readiness,
            Duration::from_secs(30),
        ))
        .expect("fallback did not open the worker's startup gate");
    }

    #[test]
    fn overlapping_requests_coalesce_to_one_worker() {
        let mut control = SortAvailabilityBackfillControl::default();
        assert!(control.request());
        assert!(!control.request());
        control.begin_batch();
        assert!(!control.finish_batch(false));
    }

    #[test]
    fn request_during_zero_result_batch_is_not_lost() {
        let mut control = SortAvailabilityBackfillControl::default();
        assert!(control.request());
        control.begin_batch();
        assert!(!control.request());
        assert!(control.finish_batch(false));
        control.begin_batch();
        assert!(!control.finish_batch(false));
    }

    #[test]
    fn failed_batch_retries_only_after_an_explicit_overlapping_request() {
        let mut control = SortAvailabilityBackfillControl::default();
        assert!(control.request());
        control.begin_batch();
        assert!(!control.fail());
        assert!(control.request());
        control.begin_batch();
        assert!(!control.fail());

        assert!(control.request());
        control.begin_batch();
        assert!(!control.request());
        assert!(control.fail());
        control.begin_batch();
        assert!(!control.fail());
    }

    #[test]
    fn bounded_batches_continue_and_stop_prevents_restart() {
        let mut control = SortAvailabilityBackfillControl::default();
        assert!(control.request());
        control.begin_batch();
        assert!(control.finish_batch(true));
        control.stop();
        assert!(!control.request());
        assert!(!control.finish_batch(true));
    }
}

#[tauri::command]
async fn search_source(
    state: State<'_, AppState>,
    query: String,
    source_ids: Vec<String>,
    kinds: Vec<String>,
    cursor: Option<String>,
    limit: Option<usize>,
    isrc: Option<String>,
    search_id: Option<String>,
    request_id: Option<String>,
    exact_video_url: Option<bool>,
) -> Result<discovery::DiscoveryPage> {
    state
        .provider_reads
        .run(request_id, || async {
            let mut page = discovery::search_source(
                &state.discovery,
                query,
                source_ids,
                kinds,
                cursor,
                limit,
                isrc,
                search_id,
                exact_video_url.unwrap_or_default(),
            )
            .await?;
            for result in &mut page.results {
                if let Some(track) = &result.track {
                    result.track = Some(state.store.cache_track(track)?);
                }
            }
            Ok(page)
        })
        .await
}
#[tauri::command]
async fn list_search_sources(
    state: State<'_, AppState>,
) -> Result<Vec<discovery::SourceCapability>> {
    discovery::source_registry_with_remote(&state.connections, Some(&state.remote_playlists)).await
}
#[tauri::command]
async fn register_chapter_track(state: State<'_, AppState>, mut track: Track) -> Result<Track> {
    let range = track
        .playback_range
        .clone()
        .ok_or("Chapter playback range is missing")?;
    if !range.start_time.is_finite()
        || !range.end_time.is_finite()
        || range.start_time < 0.0
        || range.end_time <= range.start_time
        || range
            .parent_duration_seconds
            .is_some_and(|d| !d.is_finite() || d < range.end_time)
        || track.id != format!("chapter:{}:{}", range.parent_track_id, range.chapter_id)
        || track.provider != "chapter"
    {
        return Err("Invalid chapter identity or range".into());
    }
    let candidate: Candidate = serde_json::from_value(track.provenance["audioCandidate"].clone())
        .map_err(|_| "Chapter source is missing")?;
    acquisition::validate_source_url(&range.source_url, &candidate.provider)?;
    if candidate.url != range.source_url
        || !candidate.chapters.as_ref().is_some_and(|chapters| {
            chapters.iter().any(|c| {
                c.id == range.chapter_id
                    && c.start_seconds == range.start_time
                    && c.end_seconds == range.end_time
            })
        })
    {
        return Err("Chapter boundaries do not match the inspected source".into());
    }
    let parent: Track = serde_json::from_value(track.provenance["parentTrack"].clone())
        .map_err(|_| "Chapter parent track is missing")?;
    if parent.id != range.parent_track_id {
        return Err("Chapter parent identity does not match".into());
    }
    let refreshed = inspect_youtube_source(state.clone(), range.source_url.clone()).await?;
    if !refreshed.chapters.as_ref().is_some_and(|chapters| {
        chapters.iter().any(|c| {
            c.id == range.chapter_id
                && c.start_seconds == range.start_time
                && c.end_seconds == range.end_time
        })
    }) {
        return Err(
            "Chapter boundaries changed. Refresh this source before playing the chapter.".into(),
        );
    }
    track.provenance["audioCandidate"] =
        serde_json::to_value(refreshed).map_err(|e| e.to_string())?;
    state.store.cache_track(&parent)?;
    state.store.cache_track(&track)
}
#[tauri::command]
async fn poll_search_source(
    state: State<'_, AppState>,
    search_id: String,
    source_id: String,
) -> Result<discovery::DiscoveryPage> {
    discovery::poll_search_source(&state.discovery, &search_id, &source_id).await
}
#[tauri::command]
async fn inspect_youtube_source(state: State<'_, AppState>, url: String) -> Result<Candidate> {
    let settings = state.store.settings()?;
    let provider = if url::Url::parse(&url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .is_some_and(|h| h == "soundcloud.com" || h.ends_with(".soundcloud.com"))
    {
        "soundcloud"
    } else {
        "youtube"
    };
    acquisition::validate_source_url(&url, provider)?;
    let source = youtube_music::inspect_url_with_runtime(
        &url,
        &settings.yt_dlp_path,
        &settings.js_runtime_path,
    )
    .await?;
    let chapters = source
        .chapters
        .iter()
        .enumerate()
        .filter_map(|(index, c)| {
            let start = c["start_time"].as_f64()?;
            let end = c["end_time"].as_f64()?;
            let title = c["title"].as_str()?.trim();
            if !start.is_finite()
                || !end.is_finite()
                || start < 0.0
                || end <= start
                || title.is_empty()
                || source.duration_seconds.is_some_and(|d| end > d)
            {
                return None;
            }
            Some(Chapter {
                id: format!("chapter-{index}-{}", start.to_bits()),
                title: title.into(),
                start_seconds: start,
                end_seconds: end,
                confidence: "source_metadata_unverified".into(),
                suggested_track: None,
                suggestion_confidence: None,
            })
        })
        .collect::<Vec<_>>();
    let mut inspected = Candidate {
        id: format!("{provider}:{}", source.id),
        provider: provider.into(),
        url: url.clone(),
        title: source.title.clone(),
        uploader: source.channel.clone(),
        artwork_url: source.thumbnail_url.clone(),
        chapters: Some(chapters),
        duration_seconds: source.duration_seconds,
        permission: "unknown".into(),
        confidence: "review".into(),
        ..Candidate::default()
    };
    inspected.source_metadata = Some(serde_json::to_value(source).map_err(|e| e.to_string())?);
    Ok(inspected)
}
#[tauri::command]
async fn enrich_search_result(state: State<'_, AppState>, mut track: Track) -> Result<Track> {
    if !matches!(track.provider.as_str(), "youtube" | "soundcloud") {
        return Ok(track);
    }
    let candidate = inspect_youtube_source(state.clone(), track.source_url.clone()).await?;
    let source = candidate
        .source_metadata
        .as_ref()
        .unwrap_or(&serde_json::Value::Null)
        .clone();
    if !track.provenance.is_object() {
        track.provenance = serde_json::json!({});
    }
    let inferred = matches!(
        track.provenance["artistSource"].as_str(),
        Some("unknown" | "inferred_from_title")
    );
    if (track.artist.is_empty() || inferred)
        && source["artist"].as_str().is_some_and(|s| !s.is_empty())
    {
        track.artist = source["artist"].as_str().unwrap().into();
        track.provenance["artistSource"] = serde_json::json!("source_metadata");
    }
    if let Some(song) = source["song"].as_str().filter(|s| !s.is_empty()) {
        track.title = song.into();
    }
    if track.album.is_none() {
        track.album = source["album"].as_str().map(str::to_owned);
    }
    if track.genre.is_none() {
        track.genre = source["sourceGenres"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(|v| v.as_str())
            .map(str::to_owned);
    }
    track.duration_seconds = candidate.duration_seconds.or(track.duration_seconds);
    track.artwork_url = candidate.artwork_url.clone().or(track.artwork_url);
    track.provenance["sourceMetadata"] = source;
    track.provenance["audioCandidate"] =
        serde_json::to_value(candidate).map_err(|e| e.to_string())?;
    state.store.cache_track(&track)
}
#[tauri::command]
async fn get_autotag_jobs(state: State<'_, AppState>) -> Result<Vec<autotag::AutoTagJob>> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let autotag = state.autotag.clone();
    tokio::task::spawn_blocking(move || autotag.records())
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn get_autotag_settings(state: State<'_, AppState>) -> Result<autotag::AutoTagSettings> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let autotag = state.autotag.clone();
    tokio::task::spawn_blocking(move || autotag.settings())
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
fn save_autotag_settings(
    state: State<'_, AppState>,
    enabled: bool,
    shazam_fallback: bool,
) -> Result<autotag::AutoTagSettings> {
    state.autotag.save_settings(enabled, shazam_fallback)
}
#[tauri::command]
fn retry_autotag(state: State<'_, AppState>, asset_id: String) -> Result<bool> {
    state.autotag.retry(&asset_id)
}
#[tauri::command]
async fn repair_download_source_tags(
    state: State<'_, AppState>,
    asset_id: String,
) -> Result<autotag::DownloadSourceTagRepairResult> {
    state.autotag.repair_download_source_tags(&asset_id).await
}
#[tauri::command]
fn review_autotag_candidate(
    state: State<'_, AppState>,
    asset_id: String,
    provider_id: String,
) -> Result<autotag::AutoTagJob> {
    state.autotag.review(&asset_id, &provider_id)
}
#[tauri::command]
async fn apply_autotag_review(
    state: State<'_, AppState>,
    asset_id: String,
    field_keys: Option<Vec<String>>,
) -> Result<LocalAsset> {
    state
        .autotag
        .apply_review(&asset_id, &field_keys.unwrap_or_default())
        .await
}

#[tauri::command]
async fn apply_recognition_review(
    state: State<'_, AppState>,
    asset_id: String,
    field_keys: Vec<String>,
) -> Result<LocalAsset> {
    state
        .autotag
        .apply_recognition_review(&asset_id, &field_keys)
        .await
}

#[tauri::command]
async fn get_automation_status(state: State<'_, AppState>) -> Result<serde_json::Value> {
    // Reads settings and permissions under the store lock; the same JSON as the
    // former synchronous reply, but a lock wait no longer freezes the main thread.
    let automation = state.automation.clone();
    tokio::task::spawn_blocking(move || automation.status())
        .await
        .map_err(|error| error.to_string())
}
#[tauri::command]
fn set_automation_permissions(
    state: State<'_, AppState>,
    control: bool,
    manage: bool,
) -> Result<serde_json::Value> {
    state.automation.set_permission_values(control, manage)
}
#[tauri::command]
async fn migrate_native_playback(
    state: State<'_, AppState>,
    legacy: serde_json::Value,
) -> Result<serde_json::Value> {
    state.playback.migrate_native_playback(legacy).await
}
#[tauri::command]
fn get_playback_snapshot(state: State<'_, AppState>) -> serde_json::Value {
    state.playback.snapshot()
}
#[tauri::command]
async fn offer_durable_checkpoint_token(state: State<'_, AppState>) -> Result<String> {
    state.playback.offer_durable_checkpoint_token().await
}

#[tauri::command]
async fn submit_durable_checkpoint(
    state: State<'_, AppState>,
    command: serde_json::Value,
) -> Result<serde_json::Value> {
    state.playback.execute_durable_checkpoint(command).await
}

#[tauri::command]
async fn play_recovered_occurrence(
    state: State<'_, AppState>,
    entry_id: String,
) -> Result<serde_json::Value> {
    #[cfg(all(target_os = "linux", feature = "recovery-package-qualification"))]
    recovery_package_trace::record("explicit_play", serde_json::json!({ "entry": &entry_id }));
    state.playback.play_recovered_occurrence(entry_id).await
}

#[tauri::command]
async fn playback_command(
    state: State<'_, AppState>,
    command: serde_json::Value,
) -> Result<serde_json::Value> {
    state.playback.execute(command).await
}

// Queue projections deliberately contain only occurrence display identity.
// Compare source metadata against the active-track snapshot, where the WebView
// publisher actually sends it, while retaining the compact queue ID check.
fn webview_handoff_track_matches(
    active_track: &serde_json::Value,
    queue_track: Option<&serde_json::Value>,
    expected: &Track,
) -> bool {
    queue_track.and_then(|track| track["id"].as_str()) == Some(expected.id.as_str())
        && active_track["id"].as_str() == Some(expected.id.as_str())
        && active_track["sourceUrl"].as_str() == Some(expected.source_url.as_str())
        && active_track["durationSeconds"].as_f64() == expected.duration_seconds
}

/// CENC sources are native-decoder inputs, never WebView media URLs. Keep this
/// check ahead of transport registration and preview serialization so the
/// lease-bearing loopback URL cannot cross the Tauri command boundary.
fn ensure_webview_compatible_source(
    source: &native_output::AudioSource,
) -> std::result::Result<(), &'static str> {
    if source.cenc.is_some() {
        Err("Encrypted lossless audio requires native playback")
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod webview_handoff_snapshot_tests {
    use super::*;
    #[test]
    fn compact_queue_uses_active_track_metadata_and_rejects_changed_sources() {
        let expected = Track {
            id: "youtube:6MAzUT1YhWE".into(),
            source_url: "https://www.youtube.com/watch?v=6MAzUT1YhWE".into(),
            duration_seconds: Some(6128.0),
            ..Track::default()
        };
        let queue =
            serde_json::json!({"id":expected.id,"artist":"Fred again..","title":"Rooftop Live"});
        let active = serde_json::json!({"id":expected.id,"sourceUrl":expected.source_url,"durationSeconds":6128.0});
        assert!(webview_handoff_track_matches(
            &active,
            Some(&queue),
            &expected
        ));
        let mut changed = active.clone();
        changed["sourceUrl"] = serde_json::json!("https://www.youtube.com/watch?v=otherSource");
        assert!(!webview_handoff_track_matches(
            &changed,
            Some(&queue),
            &expected
        ));
        changed = active.clone();
        changed["durationSeconds"] = serde_json::json!(42.0);
        assert!(!webview_handoff_track_matches(
            &changed,
            Some(&queue),
            &expected
        ));
        assert!(!webview_handoff_track_matches(&active, None, &expected));
        assert!(!webview_handoff_track_matches(
            &active,
            Some(&serde_json::json!({"id":"different-occurrence-track"})),
            &expected
        ));
    }
}

#[cfg(test)]
mod webview_cenc_boundary_tests {
    use super::*;
    use std::path::PathBuf;

    fn source(cenc: bool) -> native_output::AudioSource {
        native_output::AudioSource {
            input: "http://127.0.0.1/webview-audio/test?token=redacted".into(),
            ffmpeg: PathBuf::new(),
            headers: vec![],
            decoder_hint: None,
            cenc: cenc.then(|| {
                native_output::EncryptedMp4Audio::new(
                    native_output::CencDecryptionKey::from_hex("0123456789abcdef0123456789abcdef")
                        .unwrap(),
                )
            }),
        }
    }

    #[test]
    fn encrypted_sources_are_rejected_before_webview_preview_registration() {
        assert_eq!(
            ensure_webview_compatible_source(&source(true)),
            Err("Encrypted lossless audio requires native playback")
        );
        assert!(ensure_webview_compatible_source(&source(false)).is_ok());
    }
}

#[tauri::command]
fn automation_playback_state(
    state: State<'_, AppState>,
    playback: serde_json::Value,
) -> serde_json::Value {
    if state.playback.native_enabled() {
        state.webview_identification.cancel_capture();
        return state.automation.update_playback_state(playback);
    }
    let previous = state.automation.playback_tracking_snapshot();
    let ack = state.automation.update_playback_state(playback.clone());
    if ack["accepted"].as_bool() == Some(true)
        && (playback["status"].as_str() != Some("playing")
            || playback_snapshot_track_id(&previous) != playback_snapshot_track_id(&playback)
            || previous["sessionId"] != playback["sessionId"]
            || previous["seekSerial"] != playback["seekSerial"]
            || previous["sourceGeneration"] != playback["sourceGeneration"])
    {
        state.webview_identification.cancel_capture();
    }
    ack
}

fn playback_snapshot_track_id(snapshot: &serde_json::Value) -> Option<String> {
    snapshot["trackId"]
        .as_str()
        .or_else(|| snapshot["track"]["id"].as_str())
        .map(str::to_owned)
}
#[tauri::command]
fn set_automation_frontend_ready(
    state: State<'_, AppState>,
    ready: bool,
    startup_timings: Option<serde_json::Value>,
    time_origin_ms: Option<f64>,
) {
    state.automation.set_frontend_ready(ready);
    if ready {
        #[cfg(all(target_os = "linux", feature = "recovery-package-qualification"))]
        if startup_timings
            .as_ref()
            .and_then(|timings| timings["shell.interactive"].as_f64())
            .is_some()
        {
            recovery_package_trace::frontend_ready(state.playback.recovery_mode());
        }
        state
            .automation
            .record_startup_timings(startup_timings.as_ref(), time_origin_ms);
        state
            .startup_readiness
            .store(true, std::sync::atomic::Ordering::Release);
    }
}
#[tauri::command]
fn automation_layout_complete(
    state: State<'_, AppState>,
    request_id: String,
    layout: serde_json::Value,
) {
    state
        .automation
        .complete_layout_request(&request_id, layout);
}

#[tauri::command]
fn automation_player_panel_complete(
    state: State<'_, AppState>,
    request_id: String,
    panel: String,
    status: String,
) {
    state
        .automation
        .complete_player_panel_request(&request_id, &panel, &status);
}

#[tauri::command]
fn automation_ui_navigation_complete(
    state: State<'_, AppState>,
    request_id: String,
    destination: String,
    status: String,
    release_revision: Option<String>,
    track_count: Option<usize>,
    collection_revision: Option<String>,
    classical_page: Option<serde_json::Value>,
    navigation_timings: Option<serde_json::Value>,
) {
    state.automation.complete_ui_navigation_request(
        &request_id,
        &destination,
        &status,
        release_revision.as_deref(),
        track_count,
        collection_revision.as_deref(),
        classical_page.as_ref(),
        navigation_timings.as_ref(),
    );
}

#[tauri::command]
fn automation_search_ui_complete(
    state: State<'_, AppState>,
    request_id: String,
    status: String,
    source_id: String,
    kind: String,
    result_counts: serde_json::Value,
    source_coverage: Option<serde_json::Value>,
    error_code: Option<String>,
) {
    state.automation.complete_search_ui_request(
        &request_id,
        &status,
        &source_id,
        &kind,
        &result_counts,
        source_coverage.as_ref(),
        error_code.as_deref(),
    );
}

#[tauri::command]
fn automation_search_controls_complete(
    state: State<'_, AppState>,
    request_id: String,
    result: serde_json::Value,
) {
    state
        .automation
        .complete_search_control_request(&request_id, &result);
}

#[tauri::command]
fn automation_identify_complete(
    state: State<'_, AppState>,
    capture_id: String,
    result: serde_json::Value,
    error: Option<String>,
) {
    state
        .automation
        .complete_identify_request(&capture_id, result, error);
}

#[tauri::command]
fn automation_queued_playback_accept(
    state: State<'_, AppState>,
    operation_id: String,
    request_id: String,
    receipt: serde_json::Value,
    playback: serde_json::Value,
) -> serde_json::Value {
    state
        .automation
        .accept_queued_playback(&operation_id, &request_id, receipt, playback)
}
#[tauri::command]
fn automation_queued_playback_update(
    state: State<'_, AppState>,
    operation_id: String,
    request_id: String,
    status: String,
    detail: serde_json::Value,
) -> serde_json::Value {
    state
        .automation
        .update_queued_playback(&operation_id, &request_id, &status, detail)
}
#[tauri::command]
fn automation_queued_playback_status(
    state: State<'_, AppState>,
    operation_id: String,
) -> serde_json::Value {
    state.automation.queued_playback_status(&operation_id)
}
#[tauri::command]
fn automation_playback_complete(
    state: State<'_, AppState>,
    request_id: String,
    playback: serde_json::Value,
    error: Option<String>,
) -> serde_json::Value {
    let ack = state.automation.update_playback_state(playback.clone());
    state
        .automation
        .complete_playback_request(&request_id, playback, error);
    ack
}
#[tauri::command]
fn get_browser_status(state: State<'_, AppState>) -> browser_bridge::BrowserStatus {
    state.browser.status()
}

/// Invalidate cached and in-flight playback work when provider credentials change.
/// Callers must not hold the managed-session state mutex while obtaining a status.
pub(crate) fn invalidate_managed_playback_sources(state: &AppState, providers: &[&str]) {
    if providers.is_empty() {
        return;
    }
    for provider in providers {
        state
            .acquisition
            .invalidate_playback_provider_session(provider);
    }
    cancel_preview_warmup(&state.preview_warmup_cancel);
    if let Ok(mut gate) = state.playback_resolution.lock() {
        // The frontend owns generation allocation. Repeated session events must
        // cancel existing work without consuming future frontend generations.
        let generation = gate.cancel_for_provider_session_change();
        state.webview_audio_transport.cancel_older_than(generation);
        state.webview_audio_transcoder.cancel_older_than(generation);
    }
    state.playback.cancel_all_pending_native_sources();
    state.webview_identification.clear();
}

fn changed_managed_playback_providers(
    previous: &managed_provider_session::ManagedProviderSessionStatus,
    current: &managed_provider_session::ManagedProviderSessionStatus,
) -> Vec<&'static str> {
    let stopped_changed = (previous.mode == "stopped") != (current.mode == "stopped");
    let mut changed = Vec::new();
    for (provider, previous_id, current_id) in [
        (
            "spotify",
            &previous.spotify_account_id,
            &current.spotify_account_id,
        ),
        (
            "youtube",
            &previous.youtube_account_id,
            &current.youtube_account_id,
        ),
    ] {
        if stopped_changed
            || previous_id != current_id
            || previous.account_revisions.get(provider) != current.account_revisions.get(provider)
            || (provider == "youtube"
                && previous.youtube_reconnect_required != current.youtube_reconnect_required)
        {
            changed.push(provider);
        }
    }
    changed
}

fn observe_managed_playback_session(
    state: &AppState,
    current: managed_provider_session::ManagedProviderSessionStatus,
    explicitly_changed: &[&str],
) -> managed_provider_session::ManagedProviderSessionStatus {
    let mut changed: Vec<&str> =
        if let Ok(mut previous) = state.playback_provider_session_status.lock() {
            let changed = changed_managed_playback_providers(&previous, &current);
            *previous = current.clone();
            changed
        } else {
            vec!["spotify", "youtube"]
        };
    for provider in explicitly_changed {
        if matches!(*provider, "spotify" | "youtube") && !changed.contains(provider) {
            changed.push(provider);
        }
    }
    invalidate_managed_playback_sources(state, &changed);
    current
}

#[tauri::command]
fn get_managed_provider_session_status(
    state: State<'_, AppState>,
) -> managed_provider_session::ManagedProviderSessionStatus {
    observe_managed_playback_session(&state, state.managed_provider_session.status(), &[])
}

#[tauri::command]
async fn start_managed_provider_login(
    state: State<'_, AppState>,
    provider: String,
) -> Result<managed_provider_session::ManagedProviderSessionStatus> {
    let providers = if matches!(provider.as_str(), "spotify" | "youtube") {
        vec![provider.as_str()]
    } else {
        vec![]
    };
    // Fence work already in flight before the login window can change credentials.
    invalidate_managed_playback_sources(&state, &providers);
    let result = state.managed_provider_session.start_login(&provider);
    observe_managed_playback_session(&state, state.managed_provider_session.status(), &providers);
    result
}

#[tauri::command]
fn start_managed_provider_background(
    state: State<'_, AppState>,
) -> Result<managed_provider_session::ManagedProviderSessionStatus> {
    let result = state.managed_provider_session.start_background();
    observe_managed_playback_session(&state, state.managed_provider_session.status(), &[]);
    result
}

#[tauri::command]
fn stop_managed_provider_session(
    state: State<'_, AppState>,
) -> Result<managed_provider_session::ManagedProviderSessionStatus> {
    invalidate_managed_playback_sources(&state, &["spotify", "youtube"]);
    let result = state.managed_provider_session.stop();
    observe_managed_playback_session(
        &state,
        state.managed_provider_session.status(),
        &["spotify", "youtube"],
    );
    result
}

#[tauri::command]
async fn create_verification_playlist(
    state: State<'_, AppState>,
    provider: String,
) -> Result<serde_json::Value> {
    state
        .managed_provider_session
        .create_verification_playlist(&provider)
        .await
}

#[tauri::command]
async fn confirm_managed_provider_account(
    state: State<'_, AppState>,
    provider: String,
) -> Result<managed_provider_session::ManagedProviderSessionStatus> {
    let providers = if matches!(provider.as_str(), "spotify" | "youtube") {
        vec![provider.as_str()]
    } else {
        vec![]
    };
    invalidate_managed_playback_sources(&state, &providers);
    let result = state
        .managed_provider_session
        .confirm_account(&provider)
        .await;
    observe_managed_playback_session(&state, state.managed_provider_session.status(), &providers);
    let session = result?;
    let confirmed = match provider.as_str() {
        "spotify" => session.spotify_account_id.is_some(),
        "youtube" => {
            session.youtube_account_id.is_some() && session.pending_youtube_account_id.is_none()
        }
        _ => false,
    };
    if session.transport == "native-webview-http" && session.mode == "native-ready" && confirmed {
        state.remote_playlists.restore_connection(&provider)?;
    }
    Ok(session)
}

#[tauri::command]
fn create_youtube_handoff_pairing_code(
    state: State<'_, AppState>,
) -> Result<managed_provider_session::YoutubeHandoffPairingCode> {
    state
        .managed_provider_session
        .create_youtube_handoff_pairing_code()
}
#[tauri::command]
fn request_browser_import(state: State<'_, AppState>, url: String) -> Result<String> {
    state.browser.request_import(&url)
}

fn beatport_browser_artist_credits(
    track: &models::Track,
) -> Option<Vec<browser_bridge::BrowserArtistCredit>> {
    let artists = track.provenance["raw"]["artists"].as_array()?;
    if artists.is_empty() || artists.len() > 32 {
        return None;
    }
    let mut credits = Vec::with_capacity(artists.len());
    for (index, row) in artists.iter().enumerate() {
        let identity = row.get("artist").unwrap_or(row);
        let name = row["name"]
            .as_str()
            .or(identity["name"].as_str())
            .or(identity["artist_name"].as_str())?
            .trim();
        if name.is_empty() || name.len() > 512 || name.chars().any(char::is_control) {
            return None;
        }
        let role = row["role"]["name"]
            .as_str()
            .or(row["role"].as_str())
            .filter(|value| !value.trim().is_empty())
            .unwrap_or("artist");
        let provider_id = row["id"]
            .as_str()
            .or(identity["id"].as_str())
            .map(str::to_owned);
        credits.push(browser_bridge::BrowserArtistCredit {
            name: name.to_owned(),
            role: Some(role.to_owned()),
            provider_id,
            join_phrase: Some(if index + 1 < artists.len() {
                ", ".to_owned()
            } else {
                String::new()
            }),
            provenance: Some("beatportCatalogArtistRow".into()),
        });
    }
    Some(credits)
}

pub(crate) async fn read_collection_snapshot(
    url: &str,
    connections: &connections::ConnectionManager,
) -> Result<browser_bridge::BrowserSnapshot> {
    let provider = browser_bridge::provider_from_url(&url)?;
    let snapshot = if matches!(provider, "beatport" | "traxsource") {
        let source = providers::provider(provider)?.get_chart(&url).await?;
        let entries = source
            .tracks
            .into_iter()
            .enumerate()
            .map(|(index, t)| browser_bridge::BrowserEntry {
                metadata: serde_json::json!({"remixers":t.remixers.clone().map(serde_json::to_value).and_then(std::result::Result::ok).unwrap_or_else(||t.provenance["remixers"].clone())}),
                artist_credits: beatport_browser_artist_credits(&t),
                provider_id: Some(t.provider_id),
                source_url: Some(t.source_url),
                artist: t.artist,
                title: t.title,
                version: t.version,
                position: (index + 1) as u32,
                rank: t.rank,
                duration_seconds: t.duration_seconds,
                bpm: t.bpm,
                key: t.key,
                album: t.album,
                label: t.label,
                genre: t.genre,
                release_date: t.release_date,
                artwork_url: t.artwork_url,
                isrc: t.isrc,
                catalog_number: t.catalog_number,
            })
            .collect::<Vec<_>>();
        let top100 = url.ends_with("/top-100") || url.ends_with("/top");
        browser_bridge::BrowserSnapshot {
            failed_sources: vec![],
            album_urls: vec![],
            schema_version: 1,
            provider: provider.into(),
            kind: "chart".into(),
            title: source.title,
            raw_page_title: None,
            source_url: source.source_url,
            captured_at: chrono::Utc::now().to_rfc3339(),
            complete: top100 && entries.len() == 100,
            expected_total: top100.then_some(100),
            warnings: if top100 {
                vec![]
            } else {
                vec![
                    "Direct page capture has no verified total; retained as a partial import."
                        .into(),
                ]
            },
            entries,
        }
    } else {
        collection_sources::import_source(&url, connections).await?
    };
    Ok(snapshot)
}

#[tauri::command]
async fn import_collection_url(
    state: State<'_, AppState>,
    url: String,
) -> Result<browser_bridge::BrowserImportResult> {
    let snapshot = read_collection_snapshot(&url, &state.connections).await?;
    let mut chart = browser_bridge::validate_snapshot(&snapshot)?;
    for track in &mut chart.tracks {
        track.provenance["browserImport"] = serde_json::json!(false);
        track.provenance["captureMethod"] = serde_json::json!("direct");
        track.provenance["identity"] = serde_json::json!("unverified source metadata");
    }
    state.store.import_browser_chart(&chart, &snapshot)
}
#[tauri::command]
async fn preview_collection_import(
    state: State<'_, AppState>,
    url: String,
) -> Result<serde_json::Value> {
    let snapshot = read_collection_snapshot(&url, &state.connections).await?;
    collection_imports::preview(&state.store, snapshot)
}
#[tauri::command]
fn apply_collection_import(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    preview_id: String,
    destination_collection_id: Option<String>,
    duplicate_policy: Option<String>,
    folder_path: Option<String>,
    section_name: Option<String>,
) -> Result<browser_bridge::BrowserImportResult> {
    let result = collection_imports::apply_with_destination(
        &state.store,
        &preview_id,
        destination_collection_id.as_deref(),
        duplicate_policy.as_deref(),
        folder_path.as_deref(),
        section_name.as_deref(),
    )?;
    let _ = app.emit("browser-imported", &result);
    Ok(result)
}
#[tauri::command]
async fn retry_import_failures(
    state: State<'_, AppState>,
    import_id: String,
) -> Result<serde_json::Value> {
    collection_imports::retry(&state.store, &import_id).await
}
#[tauri::command]
async fn enrich_import_track(
    state: State<'_, AppState>,
    track_id: String,
) -> Result<serde_json::Value> {
    collection_imports::enrich(&state.store, &track_id).await
}
#[tauri::command]
fn set_import_playback_mode(
    state: State<'_, AppState>,
    track_id: String,
    mode: String,
) -> Result<Track> {
    if !matches!(mode.as_str(), "source" | "lookup") {
        return Err("Choose source or lookup".into());
    }
    let mut track = state
        .store
        .get_track(&track_id)?
        .ok_or("Saved track not found")?;
    if track.playback_range.is_some() || track.provider == "radio" {
        return Err("Chapters and radio keep their exact source".into());
    }
    if !track.provenance.is_object() {
        track.provenance = serde_json::json!({});
    }
    track.provenance["playbackMode"] = serde_json::json!(mode);
    if !track.provenance["manualFields"].is_object() {
        track.provenance["manualFields"] = serde_json::json!({});
    }
    track.provenance["manualFields"]["playbackMode"] = serde_json::json!(true);
    state.store.cache_track(&track)
}

#[tauri::command]
async fn list_browser_imports(
    state: State<'_, AppState>,
) -> Result<Vec<browser_bridge::BrowserImportResult>> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.list_browser_imports())
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn load_browser_import(state: State<'_, AppState>, id: String) -> Result<Chart> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.load_browser_import(&id))
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
fn import_browser_snapshot(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    snapshot: browser_bridge::BrowserSnapshot,
) -> Result<browser_bridge::BrowserImportResult> {
    let chart = browser_bridge::validate_snapshot(&snapshot)?;
    let result = state.store.import_browser_chart(&chart, &snapshot)?;
    let _ = app.emit("browser-imported", &result);
    Ok(result)
}

#[tauri::command]
fn list_genres(provider_id: String) -> Result<Vec<Genre>> {
    Ok(providers::provider(&provider_id)?.list_genres())
}
#[tauri::command]
async fn get_chart(
    state: State<'_, AppState>,
    provider_id: String,
    url: String,
    refresh: bool,
) -> Result<Chart> {
    let adapter = providers::provider(&provider_id)?;
    let cached = state.store.latest_snapshot(&provider_id, &url)?;
    if !refresh {
        if let Some(c) = &cached {
            if chrono::DateTime::parse_from_rfc3339(&c.fetched_at)
                .is_ok_and(|t| chrono::Utc::now().signed_duration_since(t).num_hours() < 6)
            {
                return state.store.load_snapshot(&c.id);
            }
        }
    }
    match adapter.get_chart(&url).await {
        Ok(chart) => state.store.save_chart(&chart),
        Err(e) => match cached {
            Some(c) => {
                let mut c = state.store.load_snapshot(&c.id)?;
                c.stale = true;
                c.warning = Some(format!("Showing cached chart: {e}"));
                Ok(c)
            }
            None => Err(e),
        },
    }
}
#[tauri::command]
async fn list_snapshots(
    state: State<'_, AppState>,
    provider_id: String,
    url: String,
) -> Result<Vec<Chart>> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.list_snapshots(&provider_id, &url))
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn get_chart_memberships(
    state: State<'_, AppState>,
    track_id: String,
) -> Result<Vec<ChartMembership>> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.chart_memberships(&track_id))
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn load_snapshot(state: State<'_, AppState>, id: String) -> Result<Chart> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.load_snapshot(&id))
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn get_track_details(state: State<'_, AppState>, track: Track) -> Result<Track> {
    if track
        .provenance
        .get("browserImport")
        .and_then(|v| v.as_bool())
        == Some(true)
    {
        return state.store.cache_track(&track);
    }
    if let Some(mut cached) = state.store.get_track(&track.id)? {
        if cached
            .provenance
            .get("detailsFetchedAt")
            .and_then(|v| v.as_str())
            .and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok())
            .is_some_and(|date| chrono::Utc::now().signed_duration_since(date).num_days() < 7)
        {
            cached.rank = track.rank;
            return Ok(cached);
        }
    }
    let mut details = providers::provider(&track.provider)?
        .get_track_details(&track)
        .await?;
    if !details.provenance.is_object() {
        details.provenance = serde_json::json!({});
    }
    details.provenance["detailsFetchedAt"] = serde_json::json!(chrono::Utc::now().to_rfc3339());
    state.store.cache_track(&details)
}

/// Collect exact paths that the current Tauri scope does not already allow.
/// Call this before adding per-file grants so the scope's allowed-pattern set
/// remains stable throughout classification.
fn asset_paths_needing_explicit_grants(
    scope: &tauri::scope::fs::Scope,
    paths: impl IntoIterator<Item = String>,
    music_root: Option<&Path>,
) -> (Vec<String>, usize) {
    let mut needs_grant = Vec::new();
    let mut already_allowed = 0usize;
    for path in paths {
        // This lexical check only limits which paths need an exact Tauri
        // scope check. It never authorizes a path; all other paths retain the
        // explicit allow_file behavior.
        let could_use_music_root =
            music_root.is_some_and(|root| Path::new(&path).starts_with(root));
        if could_use_music_root && scope.is_allowed(&path) {
            already_allowed += 1;
        } else {
            needs_grant.push(path);
        }
    }
    (needs_grant, already_allowed)
}

/// Resolve the complete safe playback path for the WebView player. This uses the
/// same bounded source search and full-metadata identity checks as native output,
/// and only then returns the short-lived stream URL to the renderer.
fn webview_header_policy(headers: &[(String, String)]) -> serde_json::Value {
    let mut authorization = false;
    let mut cookie = false;
    let mut referer = false;
    let mut origin = false;
    let mut user_agent = false;
    let mut other = false;
    for (name, _) in headers {
        match name.to_ascii_lowercase().as_str() {
            "authorization" => authorization = true,
            "cookie" => cookie = true,
            "referer" => referer = true,
            "origin" => origin = true,
            "user-agent" => user_agent = true,
            _ => other = true,
        }
    }
    serde_json::json!({"headerCount":headers.len().min(10000),"authorization":authorization,
        "cookie":cookie,"referer":referer,"origin":origin,"userAgent":user_agent,"other":other})
}

fn cancel_preview_warmup(slot: &std::sync::Mutex<Option<tokio::sync::watch::Sender<bool>>>) {
    if let Ok(mut previous) = slot.lock() {
        if let Some(cancel) = previous.take() {
            cancel.send_replace(true);
        }
    }
}

/// The client may shorten the remaining attempt budget but may not extend the
/// configured startup deadline. Legacy settings resolve to twenty seconds.
fn playback_request_budget(settings: &Settings, budget_ms: Option<u64>) -> std::time::Duration {
    let maximum_ms = settings.playback_startup_timeout().as_millis() as u64;
    std::time::Duration::from_millis(budget_ms.unwrap_or(maximum_ms).clamp(1, maximum_ms))
}

// This is source-bound extractor metadata, not a measurement of decoded PCM.
fn youtube_aac_extractor_duration(
    candidate: Option<&Candidate>,
    quality: &serde_json::Value,
) -> Option<f64> {
    let candidate = candidate?;
    let id = candidate.id.strip_prefix("youtube:")?;
    if candidate.provider != "youtube"
        || id.is_empty()
        || quality["resolvedProviderId"].as_str() != Some(id)
        || quality["mimeType"].as_str() != Some("audio/mp4")
        || !quality["codec"]
            .as_str()
            .is_some_and(|codec| codec.eq_ignore_ascii_case("mp4a.40.2"))
        || quality["formatHasVideo"] != false
    {
        return None;
    }
    quality["extractedDurationSeconds"]
        .as_f64()
        .filter(|duration| duration.is_finite() && *duration > 0.0 && *duration <= 86_400.0)
}

fn should_relay_seek_recovery_source(
    seek_recovery: bool,
    track: &Track,
    candidate: Option<&Candidate>,
    source_url: &str,
    local_source: bool,
    is_station: bool,
) -> bool {
    if !seek_recovery || local_source || is_station || track.provider != "youtube" {
        return false;
    }
    let Some(candidate) = candidate else {
        return false;
    };
    let Some(video_id) = candidate.id.strip_prefix("youtube:") else {
        return false;
    };
    if candidate.provider != "youtube"
        || video_id != track.provider_id
        || candidate.source.is_some()
        || candidate
            .chapters
            .as_ref()
            .is_some_and(|chapters| !chapters.is_empty())
        || track.provenance["chapters"]
            .as_array()
            .is_some_and(|chapters| !chapters.is_empty())
        || track.local_path.is_some()
        || track.asset_id.is_some()
        || track.playback_range.is_some()
        || track
            .version
            .as_deref()
            .is_some_and(|version| !version.trim().is_empty())
        || !track
            .duration_seconds
            .is_some_and(|duration| duration.is_finite() && (5.0..=86_400.0).contains(&duration))
        || acquisition::validate_source_url(&candidate.url, "youtube").is_err()
        || acquisition::youtube_video_id(&candidate.url).as_deref() != Some(video_id)
        || acquisition::validate_source_url(&track.source_url, "youtube").is_err()
        || acquisition::youtube_video_id(&track.source_url).as_deref() != Some(video_id)
    {
        return false;
    }
    let Ok(url) = acquisition::validate_source_url(source_url, "direct") else {
        return false;
    };
    url.host_str()
        .is_some_and(|host| host == "googlevideo.com" || host.ends_with(".googlevideo.com"))
}

fn playback_normalization_route(
    local_source: bool,
    relay_registered: bool,
    transcode_registered: bool,
) -> &'static str {
    webview_audio_transport::normalization_route_capability(
        local_source || relay_registered || transcode_registered,
    )
}

fn playback_relay_required(
    source: &crate::native_output::AudioSource,
    transcode_required: bool,
    seek_recovery_relay: bool,
    normalization_route_required: bool,
) -> bool {
    transcode_required
        || seek_recovery_relay
        || webview_audio_transport::needs_relay_for_normalization(
            source,
            normalization_route_required,
        )
}

#[tauri::command]
fn cancel_playback_resolution(state: State<'_, AppState>, request_generation: u64) -> Result<()> {
    cancel_preview_warmup(&state.preview_warmup_cancel);
    state
        .webview_audio_transport
        .cancel_older_than(request_generation);
    state
        .webview_audio_transcoder
        .cancel_older_than(request_generation);
    state
        .playback_resolution
        .lock()
        .map_err(|_| "Playback resolver unavailable")?
        .cancel_older_than(request_generation);
    state
        .playback
        .cancel_pending_native_sources_older_than(request_generation);
    Ok(())
}

fn metadata_preview(track: &Track) -> Preview {
    if let Some(url) = track
        .preview_url
        .as_ref()
        .filter(|raw| acquisition::validate_source_url(raw, "direct").is_ok())
    {
        return Preview {
            kind: "audio".into(),
            url: url.clone(),
            can_seek: true,
            can_volume: true,
            can_autoplay: true,
            is_excerpt: true,
        };
    }
    Preview {
        kind: "external".into(),
        url: track.source_url.clone(),
        can_seek: false,
        can_volume: false,
        can_autoplay: false,
        is_excerpt: false,
    }
}

#[cfg(test)]
mod playback_metadata_tests {
    use super::*;
    #[test]
    fn playback_resolution_generation_cancels_only_older_requests() {
        let mut gate = PlaybackResolutionGate::default();
        let (_first, first_rx) = gate.begin(1).unwrap();
        gate.cancel_older_than(1);
        assert!(!*first_rx.borrow(), "same-generation cancel is a no-op");
        gate.cancel_older_than(2);
        assert!(
            *first_rx.borrow(),
            "a newer generation cancels the old resolver"
        );
        assert!(
            gate.begin(1).is_err(),
            "stale resolver requests are rejected"
        );

        let (second, second_rx) = gate.begin(2).unwrap();
        gate.cancel_older_than(2);
        assert!(
            !*second_rx.borrow(),
            "late same-generation cancel cannot cancel current work"
        );
        gate.finish(2, &second);
    }

    #[test]
    fn delayed_same_generation_fence_keeps_new_source_lease() {
        let mut gate = PlaybackResolutionGate::default();
        let (second, second_rx) = gate.begin(2).unwrap();
        let candidate = crate::models::Candidate {
            id: "youtube:lSmAz2rIBnE".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=lSmAz2rIBnE".into(),
            title: "Tengo tengo".into(),
            ..crate::models::Candidate::default()
        };
        gate.resolved_stream_source = Some(ResolvedStreamSourceBinding {
            generation: 2,
            track_id: "search:recording-1".into(),
            recording_identity: "identity".into(),
            candidate: candidate.clone(),
        });
        gate.cancel_older_than(2);
        assert!(!*second_rx.borrow());
        assert_eq!(
            gate.stream_candidate_for(
                2,
                "search:recording-1",
                Some("identity"),
                "youtube",
                "youtube:lSmAz2rIBnE",
            )
            .map(|value| value.id),
            Some(candidate.id)
        );
        gate.cancel_older_than(3);
        assert!(gate.resolved_stream_source.is_none());
        assert!(gate.stream_source_cancelled);
        assert!(*second_rx.borrow());
    }

    #[test]
    fn main_playback_normalization_route_matches_registered_transport() {
        let direct_source = crate::native_output::AudioSource {
            input: "https://cdn.example/audio.mp3".into(),
            ffmpeg: std::path::PathBuf::from("ffmpeg"),
            headers: vec![],
            decoder_hint: None,
            cenc: None,
        };
        assert!(!playback_relay_required(
            &direct_source,
            false,
            false,
            false,
        ));
        assert_eq!(
            playback_normalization_route(false, false, false),
            "unsupported",
            "the direct source is never advertised as Web Audio capable"
        );
        assert!(playback_relay_required(&direct_source, false, false, true,));
        assert_eq!(
            playback_normalization_route(false, true, false),
            "same-origin-relay",
            "a registered loopback relay is exposed as the capable source"
        );
        assert_eq!(
            playback_normalization_route(true, false, false),
            "same-origin-relay",
            "registered local audio is also an app-owned CORS route"
        );
        assert_eq!(
            playback_normalization_route(false, false, true),
            "same-origin-relay",
            "the registered transcode route is app-owned"
        );
    }

    #[test]
    fn active_candidate_lease_binds_unsaved_catalog_recording_and_exact_source() {
        let context = analysis_stream_selection::StreamMediaTrackContext {
            id: "search:musicbrainz-123".into(),
            provider: "catalog".into(),
            provider_id: "musicbrainz-123".into(),
            has_playback_range: false,
            artist: "Chico and The Gypsies".into(),
            title: "Tengo tengo".into(),
            source_page_url: None,
            version: None,
            album: None,
            album_artist: None,
            duration_seconds: Some(155.0),
            isrc: None,
            catalog_number: None,
            release_date: None,
            recording_date: None,
        };
        let analysis_track = context
            .clone()
            .into_sanitized_track(155.364_716_553, "youtube", "youtube:lSmAz2rIBnE")
            .unwrap();
        let mut playback_track = analysis_track.clone();
        playback_track.duration_seconds = Some(155.0);
        let recording_identity =
            analysis_stream_selection::stream_media_identity_fingerprint(&playback_track).unwrap();
        let candidate = crate::models::Candidate {
            id: "youtube:lSmAz2rIBnE".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=lSmAz2rIBnE".into(),
            title: "Tengo tengo".into(),
            ..crate::models::Candidate::default()
        };
        let mut gate = PlaybackResolutionGate::default();
        let _ = gate.begin(41).unwrap();
        gate.resolved_stream_source = Some(ResolvedStreamSourceBinding {
            generation: 41,
            track_id: analysis_track.id.clone(),
            recording_identity: recording_identity.clone(),
            candidate: candidate.clone(),
        });
        assert_eq!(
            gate.stream_candidate_for(
                41,
                &analysis_track.id,
                analysis_stream_selection::stream_media_identity_fingerprint(&analysis_track)
                    .as_deref(),
                "youtube",
                "youtube:lSmAz2rIBnE",
            )
            .map(|candidate| candidate.id),
            Some(candidate.id.clone()),
            "the same unsigned catalog context can use the resolver-created active source"
        );
        assert!(gate
            .stream_candidate_for(
                41,
                &analysis_track.id,
                Some("foreign-recording-fingerprint"),
                "youtube",
                "youtube:lSmAz2rIBnE",
            )
            .is_none());
        assert_eq!(
            gate.stream_candidate_rejection_reason(
                41,
                &analysis_track.id,
                Some("foreign-recording-fingerprint"),
                "youtube",
                "youtube:lSmAz2rIBnE",
            ),
            "active YouTube recording context does not match"
        );
        assert!(gate
            .stream_candidate_for(
                40,
                &analysis_track.id,
                Some(&recording_identity),
                "youtube",
                "youtube:lSmAz2rIBnE",
            )
            .is_none());
        assert!(gate
            .stream_candidate_for(
                41,
                &analysis_track.id,
                Some(&recording_identity),
                "youtube",
                "youtube:aaaaaaaaaaa",
            )
            .is_none());
        let mut changed_track = analysis_track;
        changed_track.title.push_str(" live");
        assert!(gate
            .stream_candidate_for(
                41,
                &changed_track.id,
                analysis_stream_selection::stream_media_identity_fingerprint(&changed_track)
                    .as_deref(),
                "youtube",
                "youtube:lSmAz2rIBnE",
            )
            .is_none());
        gate.cancel_older_than(42);
        assert!(gate.resolved_stream_source.is_none());
        assert_eq!(
            gate.stream_candidate_rejection_reason(
                41,
                "search:recording-1",
                Some("identity"),
                "youtube",
                "youtube:lSmAz2rIBnE",
            ),
            "active YouTube source lease was cancelled"
        );
    }

    #[test]
    fn explicit_youtube_audio_handoff_needs_exact_track_and_extractor_id() {
        let context = analysis_stream_selection::StreamMediaTrackContext {
            id: "search:musicbrainz-123".into(),
            provider: "catalog".into(),
            provider_id: "musicbrainz-123".into(),
            has_playback_range: false,
            artist: String::new(),
            title: "Tengo tengo".into(),
            source_page_url: None,
            version: None,
            album: None,
            album_artist: None,
            duration_seconds: Some(155.0),
            isrc: None,
            catalog_number: None,
            release_date: None,
            recording_date: None,
        };
        let candidate = crate::models::Candidate {
            id: "youtube:lSmAz2rIBnE".into(),
            provider: "youtube".into(),
            url: "https://attacker.invalid/untrusted".into(),
            title: "client supplied title".into(),
            ..crate::models::Candidate::default()
        };
        let audio = crate::acquisition::PreviewAudio {
            provider_session: None,
            url: "https://signed.invalid/private?token=secret".into(),
            mime_type: "audio/mp4".into(),
            codec: Some("aac".into()),
            bitrate_kbps: Some(128.0),
            duration_seconds: Some(155.364_716_553),
            selected_format_id: None,
            selected_format_has_video: false,
            source_metadata: None,
            resolved_title: Some("Tengo tengo".into()),
            resolved_provider_id: Some("lSmAz2rIBnE".into()),
            chapters: Some(vec![]),
            expected_content_length: None,
            headers: vec![],
        };
        let binding = candidate_audio_stream_binding(
            52,
            "search:musicbrainz-123",
            Some(&context),
            &candidate,
            &audio,
        )
        .expect("a validated exact-source handoff may lease an unsaved catalog track");
        assert_eq!(binding.generation, 52);
        assert_eq!(binding.track_id, context.id);
        assert_eq!(binding.candidate.id, "youtube:lSmAz2rIBnE");
        assert_eq!(binding.candidate.title, "Tengo tengo");
        assert_eq!(
            binding.candidate.url,
            "https://www.youtube.com/watch?v=lSmAz2rIBnE"
        );
        let projected = context
            .clone()
            .into_active_youtube_handoff_track(155.364_716_553, "youtube:lSmAz2rIBnE")
            .unwrap();
        let fingerprint = analysis_stream_selection::stream_media_identity_fingerprint(&projected);
        let mut gate = PlaybackResolutionGate::default();
        gate.generation = 52;
        gate.resolved_stream_source = Some(binding.clone());
        assert!(
            stream_media_cache_lookup_track(
                &gate,
                &context,
                155.364_716_553,
                "youtube",
                "youtube:lSmAz2rIBnE",
            )
            .is_ok(),
            "artistless cache lookup uses the exact current source lease"
        );
        assert!(
            stream_media_cache_lookup_track(
                &PlaybackResolutionGate::default(),
                &context,
                155.364_716_553,
                "youtube",
                "youtube:lSmAz2rIBnE",
            )
            .is_err(),
            "artistless lookup without a lease remains rejected"
        );
        assert!(stream_media_cache_lookup_track(
            &gate,
            &context,
            155.364_716_553,
            "youtube",
            "youtube:aaaaaaaaaaa",
        )
        .is_err());
        assert!(stream_media_cache_lookup_track(
            &gate,
            &context,
            155.364_716_553,
            "soundcloud",
            "youtube:lSmAz2rIBnE",
        )
        .is_err());
        let changed_cache_context = analysis_stream_selection::StreamMediaTrackContext {
            title: "Changed title".into(),
            ..context.clone()
        };
        assert!(
            stream_media_cache_lookup_track(
                &gate,
                &changed_cache_context,
                155.364_716_553,
                "youtube",
                "youtube:lSmAz2rIBnE",
            )
            .is_err(),
            "recording identity changes cannot read the leased cache entry"
        );
        assert!(
            active_stream_candidate_for_context(
                &gate,
                52,
                &context,
                155.364_716_553,
                "youtube",
                "youtube:lSmAz2rIBnE",
            )
            .unwrap()
            .is_some(),
            "blank artist is admitted only through a matching active lease"
        );
        assert!(
            active_stream_candidate_for_context(
                &PlaybackResolutionGate::default(),
                52,
                &context,
                155.364_716_553,
                "youtube",
                "youtube:lSmAz2rIBnE",
            )
            .is_err(),
            "no lease keeps the strict missing-artist rejection"
        );
        assert_eq!(
            PlaybackResolutionGate::default().stream_candidate_rejection_reason(
                52,
                &context.id,
                None,
                "youtube",
                "youtube:lSmAz2rIBnE",
            ),
            "no active YouTube source binding"
        );
        assert!(
            active_stream_candidate_for_context(
                &gate,
                52,
                &context,
                155.364_716_553,
                "youtube",
                "youtube:aaaaaaaaaaa",
            )
            .is_err(),
            "a foreign source ID cannot use the active lease"
        );
        assert!(
            context
                .clone()
                .into_sanitized_track(155.364_716_553, "youtube", "youtube:lSmAz2rIBnE")
                .is_err(),
            "requests without generation lease stay on the strict projection"
        );
        assert!(
            gate.stream_candidate_for(
                52,
                &context.id,
                fingerprint.as_deref(),
                "youtube",
                "youtube:lSmAz2rIBnE",
            )
            .is_some(),
            "only the exact request projection should retrieve the active source lease"
        );
        assert!(gate
            .stream_candidate_for(
                51,
                &context.id,
                fingerprint.as_deref(),
                "youtube",
                "youtube:lSmAz2rIBnE",
            )
            .is_none());
        assert!(gate
            .stream_candidate_for(
                52,
                &context.id,
                fingerprint.as_deref(),
                "youtube",
                "youtube:aaaaaaaaaaa",
            )
            .is_none());
        assert_eq!(
            gate.stream_candidate_rejection_reason(
                52,
                &context.id,
                fingerprint.as_deref(),
                "youtube",
                "youtube:aaaaaaaaaaa",
            ),
            "active YouTube source ID does not match"
        );
        let changed = analysis_stream_selection::StreamMediaTrackContext {
            title: "A different catalog title".into(),
            ..context.clone()
        }
        .into_active_youtube_handoff_track(155.364_716_553, "youtube:lSmAz2rIBnE")
        .unwrap();
        assert!(gate
            .stream_candidate_for(
                52,
                &context.id,
                analysis_stream_selection::stream_media_identity_fingerprint(&changed).as_deref(),
                "youtube",
                "youtube:lSmAz2rIBnE",
            )
            .is_none());
        gate.cancel_older_than(53);
        assert!(
            gate.stream_candidate_for(
                52,
                &context.id,
                fingerprint.as_deref(),
                "youtube",
                "youtube:lSmAz2rIBnE",
            )
            .is_none(),
            "a cancelled/stale source lease cannot authorize analysis"
        );
        assert!(
            stream_media_cache_lookup_track(
                &gate,
                &context,
                155.364_716_553,
                "youtube",
                "youtube:lSmAz2rIBnE",
            )
            .is_err(),
            "stale generation cannot authorize artistless cache lookup"
        );
        assert!(candidate_audio_stream_binding(
            52,
            "search:other-track",
            Some(&context),
            &candidate,
            &audio,
        )
        .is_none());
        let mut malformed_candidate = candidate.clone();
        malformed_candidate.id = "youtube:aaaaaaaaaaa".into();
        assert!(candidate_audio_stream_binding(
            52,
            "search:musicbrainz-123",
            Some(&context),
            &malformed_candidate,
            &audio,
        )
        .is_none());
        let mut wrong_audio = audio.clone();
        wrong_audio.resolved_provider_id = Some("aaaaaaaaaaa".into());
        assert!(candidate_audio_stream_binding(
            52,
            "search:musicbrainz-123",
            Some(&context),
            &candidate,
            &wrong_audio,
        )
        .is_none());
        let mut missing_resolved_duration = audio.clone();
        missing_resolved_duration.duration_seconds = None;
        assert!(candidate_audio_stream_binding(
            52,
            "search:musicbrainz-123",
            Some(&context),
            &candidate,
            &missing_resolved_duration,
        )
        .is_none());
        let mut malformed_resolved_title = audio.clone();
        malformed_resolved_title.resolved_title = Some("Tengo\ntengo".into());
        assert!(candidate_audio_stream_binding(
            52,
            "search:musicbrainz-123",
            Some(&context),
            &candidate,
            &malformed_resolved_title,
        )
        .is_none());
        let excerpt = analysis_stream_selection::StreamMediaTrackContext {
            has_playback_range: true,
            ..context.clone()
        };
        assert!(candidate_audio_stream_binding(
            52,
            "search:musicbrainz-123",
            Some(&excerpt),
            &candidate,
            &audio,
        )
        .is_none());
        let wrong_page = analysis_stream_selection::StreamMediaTrackContext {
            source_page_url: Some("https://www.youtube.com/watch?v=foreignvideo1".into()),
            ..context.clone()
        };
        assert!(candidate_audio_stream_binding(
            52,
            "search:musicbrainz-123",
            Some(&wrong_page),
            &candidate,
            &audio,
        )
        .is_none());
        let current_gate = PlaybackResolutionGate {
            generation: 52,
            resolved_stream_source: Some(binding),
            ..PlaybackResolutionGate::default()
        };
        assert!(stream_media_cache_lookup_track(
            &current_gate,
            &wrong_page,
            155.364_716_553,
            "youtube",
            "youtube:lSmAz2rIBnE",
        )
        .is_err());
    }

    #[test]
    fn active_monochrome_audio_handoff_binds_only_exact_finite_canonical_resource() {
        let context = analysis_stream_selection::StreamMediaTrackContext {
            id: "catalog:recording-42".into(),
            provider: "catalog".into(),
            provider_id: "recording-42".into(),
            has_playback_range: false,
            artist: "Example Artist".into(),
            title: "Example Recording".into(),
            source_page_url: None,
            version: None,
            album: Some("Example Album".into()),
            album_artist: None,
            duration_seconds: Some(180.0),
            isrc: None,
            catalog_number: None,
            release_date: None,
            recording_date: None,
        };
        let candidate = crate::models::Candidate {
            id: "monochrome:154030613014253568".into(),
            provider: "monochrome".into(),
            url: "https://tracks.monochrome.st/track/154030613014253568".into(),
            title: "Untrusted display label".into(),
            ..crate::models::Candidate::default()
        };
        let audio = crate::acquisition::PreviewAudio {
            provider_session: None,
            url: candidate.url.clone(),
            mime_type: "audio/flac".into(),
            codec: Some("flac".into()),
            bitrate_kbps: Some(900.0),
            duration_seconds: Some(180.0),
            selected_format_id: None,
            selected_format_has_video: false,
            source_metadata: None,
            resolved_title: None,
            resolved_provider_id: None,
            chapters: Some(vec![]),
            expected_content_length: None,
            headers: vec![],
        };
        let binding =
            candidate_audio_stream_binding(93, &context.id, Some(&context), &candidate, &audio)
                .expect("the exact finite Monochrome URL was accepted for current playback");
        assert_eq!(binding.generation, 93);
        assert_eq!(binding.track_id, context.id);
        assert_eq!(binding.candidate.provider, "monochrome");
        assert_eq!(binding.candidate.id, candidate.id);
        assert_eq!(binding.candidate.url, candidate.url);
        assert_eq!(binding.candidate.title, context.title);
        let fingerprinted_track = context
            .clone()
            .into_sanitized_track(180.0, "monochrome", &candidate.id)
            .unwrap();
        let fingerprint =
            analysis_stream_selection::stream_media_identity_fingerprint(&fingerprinted_track);
        let gate = PlaybackResolutionGate {
            generation: 93,
            resolved_stream_source: Some(binding),
            ..PlaybackResolutionGate::default()
        };
        assert!(gate
            .stream_candidate_for(
                93,
                &context.id,
                fingerprint.as_deref(),
                "monochrome",
                &candidate.id,
            )
            .is_some());
        assert!(gate
            .stream_candidate_for(
                92,
                &context.id,
                fingerprint.as_deref(),
                "monochrome",
                &candidate.id,
            )
            .is_none());
        assert!(gate
            .stream_candidate_for(
                93,
                &context.id,
                fingerprint.as_deref(),
                "monochrome",
                "monochrome:154030613014253569",
            )
            .is_none());

        let mut mismatched_audio = audio.clone();
        mismatched_audio.url = "https://tracks.monochrome.st/track/154030613014253569".into();
        assert!(candidate_audio_stream_binding(
            93,
            &context.id,
            Some(&context),
            &candidate,
            &mismatched_audio,
        )
        .is_none());
        let mut malformed_url = candidate.clone();
        malformed_url.url = "https://attacker.invalid/track/154030613014253568".into();
        assert!(candidate_audio_stream_binding(
            93,
            &context.id,
            Some(&context),
            &malformed_url,
            &audio,
        )
        .is_none());
        let mut malformed_id = candidate.clone();
        malformed_id.id = "monochrome:154030613014253569".into();
        assert!(candidate_audio_stream_binding(
            93,
            &context.id,
            Some(&context),
            &malformed_id,
            &audio,
        )
        .is_none());
        let mut excerpt = context.clone();
        excerpt.has_playback_range = true;
        assert!(candidate_audio_stream_binding(
            93,
            &context.id,
            Some(&excerpt),
            &candidate,
            &audio,
        )
        .is_none());
        let mut unknown_duration = audio.clone();
        unknown_duration.duration_seconds = None;
        assert!(candidate_audio_stream_binding(
            93,
            &context.id,
            Some(&context),
            &candidate,
            &unknown_duration,
        )
        .is_none());
        assert!(candidate_audio_stream_binding(
            93,
            "another-track",
            Some(&context),
            &candidate,
            &audio,
        )
        .is_none());
    }

    #[tokio::test]
    async fn playback_resolution_budget_signals_cancellation_before_returning() {
        let (stop, mut cancelled) = tokio::sync::watch::channel(false);
        let observer = cancelled.clone();
        let result =
            resolve_with_playback_budget(std::time::Duration::from_millis(1), &stop, async move {
                cancelled
                    .changed()
                    .await
                    .map_err(|_| "cancellation channel closed".to_string())?;
                Err::<(), String>("Cancelled".into())
            })
            .await;
        assert!(result
            .unwrap_err()
            .contains("remaining playback startup budget"));
        assert!(*observer.borrow());
    }

    fn terminal_trace_fixture() -> (
        playback_sources::SourceTrace,
        Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
    ) {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let output = events.clone();
        let trace =
            playback_sources::SourceTrace::new(Some("fixture-operation".into()), None, Some(52))
                .with_test_sink(Arc::new(move |event| output.lock().unwrap().push(event)));
        (trace, events)
    }

    fn assert_one_resolution_end(events: &[serde_json::Value], cancelled: bool, deadline: bool) {
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["phase"], "resolution_start");
        assert_eq!(events[1]["phase"], "resolution_end");
        assert_eq!(events[1]["resolutionId"], events[0]["resolutionId"]);
        assert_eq!(events[1]["nativeOperationId"], "fixture-operation");
        assert_eq!(events[1]["webviewGeneration"], 52);
        assert_eq!(events[1]["details"]["ok"], false);
        assert_eq!(events[1]["details"]["cancelled"], cancelled);
        assert_eq!(events[1]["details"]["deadline"], deadline);
        assert_eq!(events[1]["details"]["abandoned"], false);
    }

    #[tokio::test]
    async fn outer_deadline_drop_emits_resolution_end_before_timer_signals_cancel() {
        let (trace, events) = terminal_trace_fixture();
        let deadline =
            playback_sources::PlaybackDeadline::after(std::time::Duration::from_millis(10));
        let (stop, cancel) = tokio::sync::watch::channel(false);
        let observer = cancel.clone();
        let inner_cancel = cancel.clone();
        let result = resolve_with_shared_playback_deadline(
            deadline,
            &stop,
            &cancel,
            Box::pin(async move {
                let _completion = playback_sources::ResolutionTraceGuard::begin(
                    trace,
                    "youtube",
                    false,
                    inner_cancel,
                    deadline,
                );
                std::future::pending::<Result<()>>().await
            }),
        )
        .await;
        assert!(result
            .unwrap_err()
            .contains("remaining playback startup budget"));
        assert!(*observer.borrow(), "timer still signals stop before return");
        assert_one_resolution_end(&events.lock().unwrap(), false, true);
    }

    #[tokio::test]
    async fn outer_cancel_drop_emits_one_cancelled_resolution_end() {
        let (trace, events) = terminal_trace_fixture();
        let deadline = playback_sources::PlaybackDeadline::after(std::time::Duration::from_secs(1));
        let (stop, cancel) = tokio::sync::watch::channel(false);
        let inner_stop = stop.clone();
        let inner_cancel = cancel.clone();
        let result = resolve_with_shared_playback_deadline(
            deadline,
            &stop,
            &cancel,
            Box::pin(async move {
                let _completion = playback_sources::ResolutionTraceGuard::begin(
                    trace,
                    "youtube",
                    false,
                    inner_cancel,
                    deadline,
                );
                inner_stop.send_replace(true);
                std::future::pending::<Result<()>>().await
            }),
        )
        .await;
        assert_eq!(result.unwrap_err(), "Cancelled");
        assert_one_resolution_end(&events.lock().unwrap(), true, false);
    }

    #[tokio::test]
    async fn external_cancel_and_expired_deadline_keep_cancel_priority_on_drop() {
        use std::future::Future;
        let (trace, events) = terminal_trace_fixture();
        let deadline = playback_sources::PlaybackDeadline::at(tokio::time::Instant::now());
        let (stop, cancel) = tokio::sync::watch::channel(false);
        let inner_cancel = cancel.clone();
        let mut inner = Box::pin(async move {
            let _completion = playback_sources::ResolutionTraceGuard::begin(
                trace,
                "youtube",
                false,
                inner_cancel,
                deadline,
            );
            std::future::pending::<Result<()>>().await
        });
        // Start the resolution before the caller observes both ready outcomes.
        std::future::poll_fn(|cx| {
            assert!(inner.as_mut().poll(cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        stop.send_replace(true);
        let result = resolve_with_shared_playback_deadline(deadline, &stop, &cancel, inner).await;
        assert_eq!(result.unwrap_err(), "Cancelled");
        assert_one_resolution_end(&events.lock().unwrap(), true, false);
    }

    #[tokio::test]
    async fn shared_deadline_normalizes_nested_subbudget_timeout_to_public_error() {
        let deadline = playback_sources::PlaybackDeadline::at(tokio::time::Instant::now());
        let (stop, observer) = tokio::sync::watch::channel(false);
        let (_cancel_sender, cancel) = tokio::sync::watch::channel(false);
        let result = resolve_with_shared_playback_deadline(
            deadline,
            &stop,
            &cancel,
            Box::pin(async { Err::<(), _>("Audio stream resolution timed out".into()) }),
        )
        .await;
        assert_eq!(
            result.unwrap_err(),
            "Audio lookup exceeded the remaining playback startup budget"
        );
        assert!(
            *observer.borrow(),
            "deadline exhaustion signals nested work"
        );
    }

    #[tokio::test]
    async fn already_expired_deadline_overrides_ready_success_and_signals_stop() {
        let deadline = playback_sources::PlaybackDeadline::at(
            tokio::time::Instant::now() - std::time::Duration::from_secs(1),
        );
        let (stop, observer) = tokio::sync::watch::channel(false);
        let (_cancel_sender, cancel) = tokio::sync::watch::channel(false);
        let result = resolve_with_shared_playback_deadline(
            deadline,
            &stop,
            &cancel,
            Box::pin(async { Ok::<_, String>(()) }),
        )
        .await;
        assert_eq!(
            result.unwrap_err(),
            "Audio lookup exceeded the remaining playback startup budget"
        );
        assert!(*observer.borrow(), "expired deadline signals nested work");
    }

    #[test]
    fn artist_credentials_warn_for_keyring_errors_and_missing_lastfm_key() {
        let unavailable = collect_artist_credentials(true, true, |provider| match provider {
            "discogs" => Err("stub keyring failure".into()),
            "lastfm" => Ok(None),
            _ => unreachable!(),
        });
        assert!(unavailable.discogs_token.is_none());
        assert!(unavailable.lastfm_api_key.is_none());
        assert_eq!(
            unavailable.warnings,
            [
                "Discogs credentials unavailable; check Connections settings.",
                "Last.fm credentials unavailable; check Connections settings.",
            ]
        );

        let public_discogs = collect_artist_credentials(true, false, |provider| {
            assert_eq!(provider, "discogs");
            Ok(None)
        });
        assert!(public_discogs.warnings.is_empty());
    }

    #[tokio::test]
    async fn artist_command_keeps_first_match_and_does_not_skip_following_pages() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(&dir.path().join("artist-pages.sqlite")).unwrap());
        for (page, name, id) in [
            (1, "Gillian Welch", "2ff49515-1701-4bac-a53a-04345893f3f3"),
            (2, "Gillian Philip", "aab1e845-ba00-41f0-a717-46fd4ba24498"),
        ] {
            store
                .set_provider_cache(
                    "artists.search.musicbrainz",
                    &format!("gillian welch:{page}:20"),
                    &serde_json::json!({"count":40,"artists":[{"id":id,"name":name,"score":100}]}),
                    3600,
                )
                .unwrap();
        }
        let service = artists::ArtistService::new(store).unwrap();
        let credentials = artists::ArtistCredentials::default();
        for requested in [None, Some(1)] {
            let first =
                search_artist_request(&service, &credentials, "Gillian Welch", requested, Some(20))
                    .await
                    .unwrap();
            assert_eq!(first.page, 1);
            assert_eq!(first.results[0].name, "Gillian Welch");
            assert!(first.has_more);
        }
        let second =
            search_artist_request(&service, &credentials, "Gillian Welch", Some(2), Some(20))
                .await
                .unwrap();
        assert_eq!(second.page, 2);
        assert_eq!(second.results[0].name, "Gillian Philip");
        assert!(!second.has_more);
    }
    #[test]
    fn missing_storefront_preview_returns_discovery_fallback_without_accessing_provider() {
        for provider in ["traxsource", "beatport", "spotify", "import"] {
            let track = Track {
                provider: provider.into(),
                ..Default::default()
            };
            assert_eq!(metadata_preview(&track).kind, "external");
        }
    }
    #[test]
    fn public_cached_audio_preview_is_playable_and_unsafe_urls_are_not() {
        let mut track = Track {
            preview_url: Some("https://audio.example.com/preview.mp3".into()),
            ..Default::default()
        };
        assert_eq!(metadata_preview(&track).kind, "audio");
        for url in [
            "file:///tmp/audio.mp3",
            "https://localhost/audio",
            "https://user:pass@audio.example.com/preview.mp3",
        ] {
            track.preview_url = Some(url.into());
            assert_eq!(metadata_preview(&track).kind, "external");
        }
    }
}
#[tauri::command]
async fn list_favorite_track_ids(state: State<'_, AppState>) -> Result<Vec<String>> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.list_favorite_track_ids())
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn list_tracks(
    state: State<'_, AppState>,
    view: String,
    collection_id: Option<String>,
) -> Result<Vec<Track>> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        store.list_tracks(
            if view == "collections" {
                "collection"
            } else {
                &view
            },
            collection_id.as_deref(),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn check_downloads_page(
    state: State<'_, AppState>,
    track_ids: Vec<String>,
) -> Result<Vec<storage::downloads_playlist::DownloadPageAvailability>> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.check_downloads_page(&track_ids))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn remove_missing_downloads(
    state: State<'_, AppState>,
    track_id: Option<String>,
) -> Result<usize> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.remove_missing_downloads(track_id.as_deref()))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn list_tracks_page(
    state: State<'_, AppState>,
    view: String,
    collection_id: Option<String>,
    limit: usize,
    offset: usize,
    query: Option<String>,
    sort_field: Option<String>,
    direction: Option<String>,
    min_duration_seconds: Option<u32>,
    max_duration_seconds: Option<u32>,
    availability: Option<String>,
    provider: Option<String>,
    added_from: Option<String>,
) -> Result<serde_json::Value> {
    let limit = limit.clamp(1, 1000);
    let store = state.store.clone();
    let result = tokio::task::spawn_blocking(move || {
        store.list_tracks_page_with_sort_state_and_origin(
            if view == "collections" {
                "collection"
            } else {
                &view
            },
            collection_id.as_deref(),
            limit,
            offset,
            query.as_deref(),
            sort_field.as_deref(),
            direction.as_deref(),
            min_duration_seconds,
            max_duration_seconds,
            availability.as_deref(),
            provider.as_deref(),
            added_from.as_deref(),
        )
    })
    .await
    .map_err(|error| error.to_string())??;
    let (tracks, total, availability_state, sort_pending) = result;
    let pending = matches!(
        &availability_state,
        Some(storage::SortAvailabilityState::Pending)
    );
    let sort_availability = match availability_state {
        Some(storage::SortAvailabilityState::Ready(fields)) => Some(fields),
        Some(storage::SortAvailabilityState::Pending) | None => None,
    };
    if sort_pending || (pending && offset == 0) {
        state.sort_availability_backfill.request();
    }
    Ok(serde_json::json!({
        "tracks": tracks, "total": total, "offset": offset, "limit": limit,
        "sortAvailability": sort_availability, "sortAvailabilityPending": pending,
        "sortPending": sort_pending
    }))
}
#[tauri::command]
async fn list_track_prefix(
    state: State<'_, AppState>,
    view: String,
    collection_id: Option<String>,
    limit: usize,
    query: Option<String>,
    sort_field: Option<String>,
    direction: Option<String>,
    min_duration_seconds: Option<u32>,
    max_duration_seconds: Option<u32>,
    availability: Option<String>,
    provider: Option<String>,
    added_from: Option<String>,
) -> Result<serde_json::Value> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        let (rows, total) = store.list_track_prefix_and_origin(
            if view == "collections" {
                "collection"
            } else {
                &view
            },
            collection_id.as_deref(),
            limit,
            query.as_deref(),
            sort_field.as_deref(),
            direction.as_deref(),
            min_duration_seconds,
            max_duration_seconds,
            availability.as_deref(),
            provider.as_deref(),
            added_from.as_deref(),
        )?;
        Ok(serde_json::json!({"rows":rows,"total":total,"limit":limit}))
    })
    .await
    .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn get_tracks(state: State<'_, AppState>, ids: Vec<String>) -> Result<Vec<Track>> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.get_tracks(&ids))
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn identify_playing_track(
    state: State<'_, AppState>,
    capture_id: Option<String>,
) -> Result<playback::PlayingTrackIdentification> {
    if state.playback.native_enabled() {
        state.playback.identify_playing_track_for(capture_id).await
    } else {
        let snapshot = state.automation.playback_snapshot();
        let generation = snapshot["sourceGeneration"]
            .as_u64()
            .ok_or("Playback source is unavailable for identification")?;
        let track_id = snapshot["trackId"]
            .as_str()
            .or_else(|| snapshot["track"]["id"].as_str())
            .ok_or("There is no current playback track")?;
        let position = snapshot["absolutePosition"]
            .as_f64()
            .or_else(|| snapshot["position"].as_f64())
            .ok_or("Current playback position is unavailable")?;
        identify_webview_track_for(&*state, generation, track_id, position, None, None, None).await
    }
}

#[tauri::command]
fn cancel_playing_track_identification(state: State<'_, AppState>, capture_id: String) -> bool {
    state
        .playback
        .cancel_playing_track_identification(&capture_id)
}

/// Keep the private WAV and registry job inside the worker until SongRec has
/// reaped its child. Dropping a timed-out JoinHandle detaches that worker; it
/// does not cancel it or release the file early.
async fn recognize_webview_pcm<T, F, Fut>(
    registry: webview_identification::WebViewIdentification,
    capture_id: String,
    job: webview_identification::PcmCaptureJob,
    wav: tempfile::NamedTempFile,
    timeout: std::time::Duration,
    timeout_message: &'static str,
    recognize: F,
) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce(std::path::PathBuf, tokio::sync::watch::Receiver<bool>) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<T>> + Send + 'static,
{
    let mut cancelled = job.cancellation();
    let worker_cancelled = cancelled.clone();
    let wav_path = wav.path().to_path_buf();
    let mut worker = tokio::spawn(async move {
        let _job = job;
        let _wav = wav;
        recognize(wav_path, worker_cancelled).await
    });
    let terminal = tokio::select! {
        result = &mut worker => return result.map_err(|_| "Audio identification worker failed")?,
        _ = async {
            loop {
                if *cancelled.borrow() { return; }
                if cancelled.changed().await.is_err() {
                    // The worker drops its registry sender just before its
                    // JoinHandle becomes ready. Closure is completion, not Cancel.
                    std::future::pending::<()>().await;
                }
            }
        } => "Audio identification was cancelled",
        _ = tokio::time::sleep(timeout) => timeout_message,
    };

    registry.cancel_pcm_capture(&capture_id);
    // The worker owns both RAII guards and can outlive this bounded wait. Never
    // abort it: SongRec may still be reading the WAV until its child is reaped.
    let _ = tokio::time::timeout(std::time::Duration::from_secs(3), &mut worker).await;
    Err(terminal.into())
}

#[cfg(test)]
mod webview_pcm_recognition_tests {
    use super::*;
    use std::io::Write;

    #[tokio::test]
    async fn successful_worker_sender_closure_is_not_cancellation() {
        for index in 0..32 {
            let registry = webview_identification::WebViewIdentification::default();
            let id = format!("successful-{index}");
            let job = registry.begin_pcm_capture(id.clone()).unwrap();
            let wav = tempfile::Builder::new().suffix(".wav").tempfile().unwrap();
            let result = recognize_webview_pcm(
                registry,
                id,
                job,
                wav,
                std::time::Duration::from_secs(1),
                "timed out",
                |_, _| async { Ok::<_, String>(42) },
            )
            .await;
            assert_eq!(result.unwrap(), 42);
        }
    }

    #[tokio::test]
    async fn cancelled_worker_keeps_private_wav_until_recognition_exits() {
        let registry = webview_identification::WebViewIdentification::default();
        let job = registry.begin_pcm_capture("owned-wav-test".into()).unwrap();
        let mut wav = tempfile::Builder::new().suffix(".wav").tempfile().unwrap();
        wav.write_all(b"test wav").unwrap();
        let path = wav.path().to_path_buf();
        let worker_registry = registry.clone();
        let worker = tokio::spawn(async move {
            recognize_webview_pcm(
                worker_registry,
                "owned-wav-test".into(),
                job,
                wav,
                std::time::Duration::from_secs(10),
                "recognition timed out",
                move |path, mut cancelled| async move {
                    cancelled
                        .changed()
                        .await
                        .map_err(|_| "cancel channel closed")?;
                    assert!(
                        path.exists(),
                        "the WAV must remain available until recognition exits"
                    );
                    Ok::<(), String>(())
                },
            )
            .await
        });
        for _ in 0..50 {
            if registry.cancel_pcm_capture("owned-wav-test") {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(worker.await.unwrap().is_err());
        assert!(
            !path.exists(),
            "the worker-owned temporary WAV is cleaned after exit"
        );
    }
}

async fn identify_webview_track_for(
    state: &AppState,
    generation: u64,
    track_id: &str,
    position_seconds: f64,
    expected_seek_serial: Option<u64>,
    expected_resource: Option<&playing_track_detections::DetectionResourceKey>,
    capture_id: Option<String>,
) -> Result<playback::PlayingTrackIdentification> {
    let current_snapshot = || {
        let native_enabled = state.playback.native_enabled();
        let snapshot = state.automation.playback_snapshot();
        (snapshot, native_enabled)
    };
    let (snapshot, native_enabled) = current_snapshot();
    let chapter_id = snapshot
        .get("chapterId")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    let playing = webview_identification::snapshot_matches_playback(
        &snapshot,
        native_enabled,
        track_id,
        generation,
        None,
        chapter_id.as_deref(),
    );
    if !playing {
        return Err("Play the current WebView track before identifying it".into());
    }
    let absolute_position = snapshot["absolutePosition"]
        .as_f64()
        .or_else(|| snapshot["position"].as_f64())
        .ok_or("Current playback position is unavailable")?;
    if !position_seconds.is_finite() || (position_seconds - absolute_position).abs() > 5.0 {
        return Err("Playback changed before identification started".into());
    }
    let seek_serial = snapshot["seekSerial"]
        .as_u64()
        .ok_or("Playback seek state is unavailable")?;
    if expected_seek_serial.is_some_and(|expected| expected != seek_serial) {
        return Err("Playback changed before track detection started".into());
    }
    let initial_source_identity = state
        .webview_identification
        .registered_resource_identity(generation, track_id);
    let initial_source_epoch = expected_resource.map(|_| {
        state
            .webview_identification
            .registered_finite_source_epoch(generation, track_id)
    });
    if matches!(initial_source_epoch, Some(None)) {
        return Err("The current finite audio source is not registered".into());
    }
    if let Some(expected_resource) = expected_resource {
        let track = detection_resource_track_from_snapshot(
            track_id,
            &snapshot,
            initial_source_identity.as_ref(),
            None,
        )
        .ok_or("The registered WebView source has no stable resource identity")?;
        let current_resource = detection_resource_key_blocking(
            state.store.clone(),
            track,
            initial_source_identity.clone(),
            None,
        )
        .await?
        .ok_or("The current source has no stable identity for track detection")?;
        if &current_resource != expected_resource {
            return Err("Playback source changed before track detection started".into());
        }
    }
    let result = state
        .webview_identification
        .identify_with_capture(generation, track_id, absolute_position, capture_id)
        .await?;
    let (snapshot_after, native_after) = current_snapshot();
    if !webview_identification::snapshot_matches_playback(
        &snapshot_after,
        native_after,
        track_id,
        generation,
        Some(seek_serial),
        chapter_id.as_deref(),
    ) {
        return Err("Playback changed during identification".into());
    }
    if result.detection_source_identity != initial_source_identity
        || initial_source_epoch.is_some_and(|expected| {
            result.detection_source_epoch != expected
                || state
                    .webview_identification
                    .registered_finite_source_epoch(generation, track_id)
                    != expected
        })
    {
        return Err("Playback source changed during track detection".into());
    }
    if let (Some(metadata), Some((start, duration)), Some(_)) = (
        result.detection_metadata.as_ref(),
        result.captured_audio_interval,
        snapshot_after.get("track"),
    ) {
        if state
            .webview_identification
            .matches_registered_finite_source(generation, track_id)
        {
            if let Some(track) = detection_resource_track_from_snapshot(
                track_id,
                &snapshot_after,
                result.detection_source_identity.as_ref(),
                None,
            ) {
                let current_source_identity = state
                    .webview_identification
                    .registered_resource_identity(generation, track_id);
                let source_owner_matches = current_source_identity
                    == result.detection_source_identity
                    && result.detection_source_epoch
                        == state
                            .webview_identification
                            .registered_finite_source_epoch(generation, track_id);
                if let Some(resource) = detection_resource_key_blocking(
                    state.store.clone(),
                    track,
                    result.detection_source_identity.clone(),
                    None,
                )
                .await?
                {
                    if source_owner_matches
                        && expected_resource.is_none_or(|expected| expected == &resource)
                    {
                        let _ = playing_track_detections::record_if_enabled(
                            &state.store,
                            &resource,
                            metadata,
                            Some(track_id),
                            start,
                            duration,
                        );
                    }
                }
            }
        }
    }
    Ok(result)
}

fn detection_resource_key(
    store: &Store,
    track: &models::Track,
    source_identity: Option<&playing_track_detections::SourceIdentity>,
    active_asset_id: Option<&str>,
) -> Option<playing_track_detections::DetectionResourceKey> {
    let local_hash = playing_track_detections::requires_verified_local_hash(
        track,
        source_identity,
        active_asset_id.is_some(),
    )
    .then(|| {
        playing_track_detections::local_asset_id_for_source(track, source_identity, active_asset_id)
            .and_then(|asset_id| {
                playing_track_detections::verified_local_asset_hash(store, asset_id)
            })
    })
    .flatten();
    playing_track_detections::DetectionResourceKey::for_playback_source(
        track,
        source_identity,
        local_hash.as_deref(),
    )
}

fn saved_track_detection_key(
    store: &Store,
    track: &models::Track,
) -> Option<playing_track_detections::DetectionResourceKey> {
    let provenance = track.provenance.as_object();
    let candidate = provenance
        .and_then(|value| value.get("audioCandidate"))
        .and_then(serde_json::Value::as_object);
    let candidate_identity = candidate.and_then(|candidate| {
        let provider = candidate.get("provider")?.as_str()?;
        let id = candidate.get("id")?.as_str()?;
        playing_track_detections::SourceIdentity::new(provider, id).map(|identity| {
            identity.with_duration_seconds(
                candidate
                    .get("durationSeconds")
                    .and_then(serde_json::Value::as_f64),
            )
        })
    });
    let source_identity = candidate_identity
        .or_else(|| {
            track.asset_id.as_deref().and_then(|asset_id| {
                playing_track_detections::SourceIdentity::new("local", asset_id)
                    .map(|identity| identity.with_duration_seconds(track.duration_seconds))
            })
        })
        .or_else(|| {
            playing_track_detections::SourceIdentity::new(&track.provider, &track.provider_id)
                .map(|identity| identity.with_duration_seconds(track.duration_seconds))
        });
    let asset_id = track.asset_id.as_deref().or_else(|| {
        source_identity
            .as_ref()
            .filter(|source| source.provider_source_id().0 == "local")
            .map(|source| source.provider_source_id().1)
    });
    detection_resource_key(store, track, source_identity.as_ref(), asset_id)
}

/// Construct only the track fields required for a resource key from the
/// playback owner and a source identity registered by the server. WebView
/// playback snapshots intentionally expose a thin track DTO, not a full
/// library Track.
fn detection_resource_track_from_snapshot(
    track_id: &str,
    snapshot: &serde_json::Value,
    source_identity: Option<&playing_track_detections::SourceIdentity>,
    active_asset_id: Option<&str>,
) -> Option<models::Track> {
    let thin = snapshot.get("track")?;
    if thin["id"]
        .as_str()
        .is_some_and(|snapshot_track_id| snapshot_track_id != track_id)
    {
        return None;
    }
    let identity = source_identity.map(|source| source.provider_source_id());
    let asset_identity = active_asset_id.or_else(|| {
        identity
            .filter(|(provider, _)| *provider == "local")
            .map(|(_, source_id)| source_id)
    });
    let provider = identity
        .map(|(provider, _)| provider.to_owned())
        .or_else(|| asset_identity.map(|_| "local".to_owned()))?;
    let provider_id = identity
        .map(|(_, source_id)| source_id.to_owned())
        .or_else(|| asset_identity.map(str::to_owned))?;
    Some(models::Track {
        id: track_id.to_owned(),
        provider,
        provider_id,
        title: thin["title"].as_str().unwrap_or_default().to_owned(),
        artist: thin["artist"].as_str().unwrap_or_default().to_owned(),
        duration_seconds: thin["durationSeconds"].as_f64(),
        asset_id: asset_identity.map(str::to_owned),
        ..models::Track::default()
    })
}

fn playback_snapshot_is_live_radio(snapshot: &serde_json::Value) -> bool {
    let track = &snapshot["track"];
    let source_kind = snapshot["sourceKind"]
        .as_str()
        .or_else(|| snapshot["quality"]["sourceKind"].as_str())
        .or_else(|| track["sourceKind"].as_str())
        .or_else(|| track["provenance"]["sourceKind"].as_str());
    let radio_provider = track["provenance"]["radioProvider"]
        .as_str()
        .or_else(|| track["radioProvider"].as_str())
        .or_else(|| snapshot["radioProvider"].as_str())
        .or_else(|| track["provider"].as_str())
        .or_else(|| snapshot["provider"].as_str())
        .or_else(|| snapshot["candidate"]["provider"].as_str())
        .map(|provider| provider.to_ascii_lowercase().replace('_', "-"));
    snapshot
        .get("radioNowPlaying")
        .is_some_and(|value| !value.is_null())
        || snapshot["isLive"].as_bool() == Some(true)
        || track["isLive"].as_bool() == Some(true)
        || source_kind == Some("radio")
        || radio_provider.is_some_and(|provider| {
            matches!(
                provider.as_str(),
                "internet-radio" | "radioparadise" | "radio-paradise"
            )
        })
}

#[cfg(test)]
mod detection_snapshot_tests {
    use super::*;

    #[test]
    fn saved_detection_identity_prefers_persisted_audio_candidate() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("saved-detection.sqlite")).unwrap();
        let track = models::Track {
            id: "library:mix".into(),
            provider: "bandcamp".into(),
            provider_id: "mix-track".into(),
            duration_seconds: Some(900.0),
            provenance: serde_json::json!({"audioCandidate": {
                "provider":"youtube", "id":"abcdefghijk", "durationSeconds":901.0
            }}),
            ..models::Track::default()
        };
        let saved_key = saved_track_detection_key(&store, &track).unwrap();
        let candidate_track = models::Track {
            provider: "youtube".into(),
            provider_id: "abcdefghijk".into(),
            duration_seconds: Some(901.0),
            ..track.clone()
        };
        let candidate_key = saved_track_detection_key(&store, &candidate_track).unwrap();
        assert_eq!(saved_key, candidate_key);
    }

    #[test]
    fn saved_detection_identity_rejects_unstable_catalog_identity() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("saved-detection.sqlite")).unwrap();
        let track = models::Track {
            id: "catalog:unresolved".into(),
            provider: "catalog".into(),
            provider_id: "recording-id".into(),
            ..models::Track::default()
        };
        assert!(saved_track_detection_key(&store, &track).is_none());
    }

    #[test]
    fn thin_webview_track_uses_registered_local_or_remote_resource_identity() {
        let snapshot = serde_json::json!({
            "trackId":"musicbrainz:recording-a",
            "track":{
                "id":"musicbrainz:recording-a",
                "artist":"Artist",
                "title":"Long Mix",
                "album":"Album",
                "artworkUrl":"https://art.example/image",
                "durationSeconds":1200.0,
                "sourceUrl":"https://example.invalid/mix",
                "localPath":"/private/library/mix.flac"
            }
        });
        assert!(serde_json::from_value::<models::Track>(snapshot["track"].clone()).is_err());

        let local =
            playing_track_detections::SourceIdentity::new("local", "asset:resolved-a").unwrap();
        let local_before = detection_resource_track_from_snapshot(
            "musicbrainz:recording-a",
            &snapshot,
            Some(&local),
            None,
        )
        .unwrap();
        let local_after = detection_resource_track_from_snapshot(
            "musicbrainz:recording-a",
            &snapshot,
            Some(&local),
            None,
        )
        .unwrap();
        assert_eq!(local_before.asset_id.as_deref(), Some("asset:resolved-a"));
        let verified_hash = "a".repeat(64);
        assert_eq!(
            playing_track_detections::DetectionResourceKey::for_playback_source(
                &local_before,
                Some(&local),
                Some(&verified_hash),
            ),
            playing_track_detections::DetectionResourceKey::for_playback_source(
                &local_after,
                Some(&local),
                Some(&verified_hash),
            )
        );

        let remote =
            playing_track_detections::SourceIdentity::new("youtube", "unsaved-video").unwrap();
        let mut remote_snapshot = snapshot.clone();
        remote_snapshot["trackId"] = serde_json::json!("musicbrainz:uninserted-recording");
        remote_snapshot["track"]["id"] = serde_json::json!("musicbrainz:uninserted-recording");
        let remote_before = detection_resource_track_from_snapshot(
            "musicbrainz:uninserted-recording",
            &remote_snapshot,
            Some(&remote),
            None,
        )
        .unwrap();
        let remote_after = detection_resource_track_from_snapshot(
            "musicbrainz:uninserted-recording",
            &remote_snapshot,
            Some(&remote),
            None,
        )
        .unwrap();
        let before_key = playing_track_detections::DetectionResourceKey::for_playback_source(
            &remote_before,
            Some(&remote),
            None,
        );
        let after_key = playing_track_detections::DetectionResourceKey::for_playback_source(
            &remote_after,
            Some(&remote),
            None,
        );
        assert!(before_key.is_some());
        assert_eq!(before_key, after_key);
        assert!(detection_resource_track_from_snapshot(
            "musicbrainz:recording-a",
            &snapshot,
            None,
            None,
        )
        .is_none());
    }

    #[test]
    fn native_sanitized_track_uses_active_asset_or_candidate_not_stripped_url() {
        let mut snapshot = serde_json::json!({
            "trackId":"musicbrainz:recording-a",
            "track":{
                "id":"musicbrainz:recording-a",
                "provider":"musicbrainz",
                "providerId":"recording-a",
                "sourceUrl":"local:/private/audio.flac",
                "localPath":"/private/audio.flac",
                "artist":"Artist",
                "title":"Mix",
                "durationSeconds":900.0,
                "favorite":false,
                "provenance":{"sourceKind":"library"}
            },
            "quality":{"sourceKind":"localAsset","assetId":"asset:active"},
            "candidate":{"provider":"youtube","id":"candidate-that-is-not-active"}
        });
        snapshot["track"]
            .as_object_mut()
            .unwrap()
            .remove("sourceUrl");
        snapshot["track"]
            .as_object_mut()
            .unwrap()
            .remove("localPath");
        assert!(serde_json::from_value::<models::Track>(snapshot["track"].clone()).is_err());

        let active_local =
            playing_track_detections::SourceIdentity::new("local", "asset:active").unwrap();
        let local_before = detection_resource_track_from_snapshot(
            "musicbrainz:recording-a",
            &snapshot,
            Some(&active_local),
            Some("asset:active"),
        )
        .unwrap();
        let verified_hash = "d".repeat(64);
        let local_key_before = playing_track_detections::DetectionResourceKey::for_playback_source(
            &local_before,
            Some(&active_local),
            Some(&verified_hash),
        );
        let local_after = detection_resource_track_from_snapshot(
            "musicbrainz:recording-a",
            &snapshot,
            Some(&active_local),
            Some("asset:active"),
        )
        .unwrap();
        assert_eq!(
            local_key_before,
            playing_track_detections::DetectionResourceKey::for_playback_source(
                &local_after,
                Some(&active_local),
                Some(&verified_hash),
            )
        );
        assert!(local_key_before.is_some());

        snapshot["quality"] = serde_json::Value::Null;
        let remote =
            playing_track_detections::SourceIdentity::new("youtube", "candidate-that-is-active")
                .unwrap();
        let remote_track = detection_resource_track_from_snapshot(
            "musicbrainz:recording-a",
            &snapshot,
            Some(&remote),
            None,
        )
        .unwrap();
        assert!(
            playing_track_detections::DetectionResourceKey::for_playback_source(
                &remote_track,
                Some(&remote),
                None,
            )
            .is_some()
        );
    }

    #[test]
    fn radio_source_filter_keeps_finite_radio_song_and_rejects_stations() {
        assert!(!playback_snapshot_is_live_radio(&serde_json::json!({
            "track":{"provider":"radio","provenance":{"sourceKind":"radioSong"}}
        })));
        assert!(playback_snapshot_is_live_radio(&serde_json::json!({
            "track":{"provenance":{"sourceKind":"radio"}}
        })));
        assert!(playback_snapshot_is_live_radio(&serde_json::json!({
            "track":{"provenance":{"radioProvider":"radio_paradise"}}
        })));
    }
}

async fn detection_resource_key_blocking(
    store: Arc<Store>,
    track: models::Track,
    source_identity: Option<playing_track_detections::SourceIdentity>,
    active_asset_id: Option<String>,
) -> Result<Option<playing_track_detections::DetectionResourceKey>> {
    tauri::async_runtime::spawn_blocking(move || {
        detection_resource_key(
            &store,
            &track,
            source_identity.as_ref(),
            active_asset_id.as_deref(),
        )
    })
    .await
    .map_err(|error| error.to_string())
}

fn current_detection_resource_key(
    state: &AppState,
    generation: u64,
    seek_serial: u64,
    track_id: &str,
) -> Result<playing_track_detections::DetectionResourceKey> {
    let snapshot = state.automation.playback_tracking_snapshot();
    if !matches!(snapshot["status"].as_str(), Some("playing" | "paused"))
        || snapshot["trackId"].as_str() != Some(track_id)
    {
        return Err("Play the current finite recording before changing detection options".into());
    }
    let native = state.playback.native_enabled();
    let current_generation = if native {
        snapshot["generation"].as_u64()
    } else {
        snapshot["sourceGeneration"].as_u64()
    };
    if current_generation != Some(generation) {
        return Err("Playback changed before detection options were read".into());
    }
    if snapshot["seekSerial"].as_u64() != Some(seek_serial) {
        return Err("Playback position changed before detection options were read".into());
    }
    if !native
        && !state
            .webview_identification
            .matches_registered_finite_source(generation, track_id)
    {
        return Err("The current finite audio source is not registered".into());
    }
    if playback_snapshot_is_live_radio(&snapshot) {
        return Err("Track detection is available for finite recordings, not live radio".into());
    }
    let local_asset_source =
        native && snapshot["quality"]["sourceKind"].as_str() == Some("localAsset");
    let active_asset_id = local_asset_source
        .then(|| snapshot["quality"]["assetId"].as_str())
        .flatten();
    let source_identity = if local_asset_source {
        active_asset_id
            .and_then(|asset_id| playing_track_detections::SourceIdentity::new("local", asset_id))
    } else if native {
        snapshot["candidate"]["provider"]
            .as_str()
            .zip(snapshot["candidate"]["id"].as_str())
            .and_then(|(provider, source_id)| {
                playing_track_detections::SourceIdentity::new(provider, source_id).map(|identity| {
                    identity
                        .with_duration_seconds(snapshot["candidate"]["durationSeconds"].as_f64())
                })
            })
    } else {
        state
            .webview_identification
            .registered_resource_identity(generation, track_id)
    };
    let track = detection_resource_track_from_snapshot(
        track_id,
        &snapshot,
        source_identity.as_ref(),
        active_asset_id,
    )
    .ok_or("The active playback source has no stable resource identity")?;
    if track.id != track_id {
        return Err("Playback track identity changed".into());
    }
    detection_resource_key(
        &state.store,
        &track,
        source_identity.as_ref(),
        active_asset_id,
    )
    .ok_or_else(|| "The current source has no stable identity for track detection".into())
}

async fn current_detection_resource_key_blocking(
    app: tauri::AppHandle,
    generation: u64,
    seek_serial: u64,
    track_id: String,
) -> Result<playing_track_detections::DetectionResourceKey> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        current_detection_resource_key(&state, generation, seek_serial, &track_id)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn get_playing_track_detections(
    app: tauri::AppHandle,
    track_id: String,
    generation: u64,
    seek_serial: u64,
) -> Result<playing_track_detections::DetectionResourceView> {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let key = current_detection_resource_key(&state, generation, seek_serial, &track_id)?;
        let view = playing_track_detections::read(&state.store, &key)?;
        if current_detection_resource_key(&state, generation, seek_serial, &track_id)? != key {
            return Err("Playback source changed while detection options were read".into());
        }
        Ok(view)
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Read detections for a saved or currently displayed track without requiring
/// it to own playback. The key is derived only from persisted source identity;
/// callers cannot select an arbitrary cache key.
#[tauri::command]
async fn get_saved_track_detections(
    app: tauri::AppHandle,
    track: models::Track,
) -> Result<playing_track_detections::DetectionResourceView> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let key = saved_track_detection_key(&state.store, &track)
            .ok_or("This track has no stable saved source identity for track detections")?;
        playing_track_detections::read(&state.store, &key)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[cfg(test)]
mod track_bookmark_key_tests {
    #[test]
    fn tracks_without_a_detection_source_are_bookmarked_by_recording() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::Store::open(&dir.path().join("library.sqlite")).unwrap();
        // An imported row without a provider ID has no detection source.
        let track = crate::models::Track {
            id: "import:partita-no-1".into(),
            provider: "import".into(),
            provider_id: String::new(),
            title: "Partita No. 1".into(),
            ..Default::default()
        };
        let key = super::track_bookmark_source_key(&store, &track).unwrap();
        assert!(key.starts_with("recording:"), "{key}");
        assert_eq!(
            key,
            super::track_bookmark_source_key(&store, &track).unwrap()
        );
        let empty = crate::models::Track::default();
        assert!(super::track_bookmark_source_key(&store, &empty).is_err());
    }
}

fn track_bookmark_source_key(store: &Store, track: &models::Track) -> Result<String> {
    // Prefer the exact source identity used for track detections; tracks without
    // one (Spotify, catalog, imports) are bookmarked by their recording ID.
    if let Some(key) = saved_track_detection_key(store, track) {
        return Ok(key.as_str().to_owned());
    }
    let recording = track.id.trim();
    if recording.is_empty() {
        return Err("This track has no identity to attach bookmarks to".to_owned());
    }
    use sha2::Digest;
    let digest = sha2::Sha256::digest(recording.as_bytes());
    Ok(format!(
        "recording:{}",
        digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    ))
}

/// Bookmarks for one playable source. Keys come from the same persisted
/// source identity as saved track detections; callers cannot choose a key.
#[tauri::command]
async fn list_track_bookmarks(
    app: tauri::AppHandle,
    track: models::Track,
) -> Result<Vec<storage::bookmarks::TrackBookmark>> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let key = track_bookmark_source_key(&state.store, &track)?;
        state.store.list_track_bookmarks(&key)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn create_track_bookmark(
    app: tauri::AppHandle,
    track: models::Track,
    position_seconds: f64,
    name: Option<String>,
) -> Result<storage::bookmarks::TrackBookmark> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let key = track_bookmark_source_key(&state.store, &track)?;
        let recording_id = (!track.id.is_empty()).then(|| track.id.clone());
        state.store.create_track_bookmark(
            &key,
            recording_id.as_deref(),
            &track,
            position_seconds,
            name.as_deref(),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn update_track_bookmark(
    app: tauri::AppHandle,
    id: String,
    name: String,
    note: String,
) -> Result<storage::bookmarks::TrackBookmark> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AppState>()
            .store
            .update_track_bookmark(&id, &name, &note)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn delete_track_bookmark(app: tauri::AppHandle, id: String) -> Result<bool> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AppState>().store.delete_track_bookmark(&id)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn list_all_track_bookmarks(
    app: tauri::AppHandle,
    query: Option<String>,
    limit: u32,
    offset: u32,
) -> Result<storage::bookmarks::TrackBookmarkPage> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AppState>()
            .store
            .list_all_track_bookmarks(query.as_deref(), limit, offset)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn set_playing_track_detection_enabled(
    app: tauri::AppHandle,
    track_id: String,
    generation: u64,
    seek_serial: u64,
    enabled: bool,
) -> Result<playing_track_detections::DetectionResourceView> {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let key = current_detection_resource_key(&state, generation, seek_serial, &track_id)?;
        if current_detection_resource_key(&state, generation, seek_serial, &track_id)? != key {
            return Err("Playback source changed while detection options were updated".into());
        }
        let view =
            playing_track_detections::set_enabled(&state.store, &key, enabled, Some(&track_id))?;
        if current_detection_resource_key(&state, generation, seek_serial, &track_id)? != key {
            return Err("Playback source changed while detection options were updated".into());
        }
        Ok(view)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn detect_playing_track_segment(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    track_id: String,
    generation: u64,
    seek_serial: u64,
    capture_id: String,
) -> Result<playing_track_detections::DetectionResourceView> {
    let current = state.automation.playback_tracking_snapshot();
    if current["status"].as_str() != Some("playing") {
        return Err("Resume this recording to detect tracks in it".into());
    }
    let key = current_detection_resource_key_blocking(
        app.clone(),
        generation,
        seek_serial,
        track_id.clone(),
    )
    .await?;
    if !playing_track_detections::read(&state.store, &key)
        .map_err(|error| error.to_string())?
        .enabled
    {
        return Err("Track detection is turned off for this recording".into());
    }
    if state.playback.native_enabled() {
        let owner_snapshot = state.automation.playback_tracking_snapshot();
        let candidate_identity = owner_snapshot["candidate"]["provider"]
            .as_str()
            .zip(owner_snapshot["candidate"]["id"].as_str());
        if current_detection_resource_key_blocking(
            app.clone(),
            generation,
            seek_serial,
            track_id.clone(),
        )
        .await?
            != key
        {
            return Err("Playback source changed before track detection started".into());
        }
        state
            .playback
            .identify_playing_track_for_owner(
                Some(capture_id.clone()),
                &track_id,
                generation,
                seek_serial,
                candidate_identity,
            )
            .await?;
    } else {
        let snapshot = state.automation.playback_tracking_snapshot();
        let position = snapshot["absolutePosition"]
            .as_f64()
            .or_else(|| snapshot["position"].as_f64())
            .ok_or("Current playback position is unavailable")?;
        identify_webview_track_for(
            &*state,
            generation,
            &track_id,
            position,
            Some(seek_serial),
            Some(&key),
            Some(capture_id),
        )
        .await?;
    }
    if current_detection_resource_key_blocking(app, generation, seek_serial, track_id.clone())
        .await?
        != key
    {
        return Err("Playback source changed during track detection".into());
    }
    playing_track_detections::read(&state.store, &key).map_err(Into::into)
}
#[tauri::command]
async fn set_favorite(state: State<'_, AppState>, track: Track, value: bool) -> Result<()> {
    set_favorite_membership(state, track, value).await
}
#[tauri::command]
fn set_disposition(state: State<'_, AppState>, track: Track, value: Option<String>) -> Result<()> {
    state.store.set_disposition(&track, value.as_deref())
}
#[tauri::command]
async fn preview_unsorted_library_entries(
    state: State<'_, AppState>,
    limit: usize,
    offset: usize,
) -> Result<storage::UnsortedLibraryPreview> {
    let store = state.store.clone();
    tauri::async_runtime::spawn_blocking(move || {
        store.preview_unsorted_library_entries(limit, offset)
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn remove_unsorted_library_entries(
    state: State<'_, AppState>,
    selections: Vec<storage::LibraryEntrySelection>,
) -> Result<storage::UnsortedLibraryRemovalResult> {
    let store = state.store.clone();
    tauri::async_runtime::spawn_blocking(move || store.remove_unsorted_library_entries(&selections))
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
fn update_track(
    state: State<'_, AppState>,
    track: Track,
    library_artist_credits: Option<Vec<storage::library::LibraryArtistCredit>>,
) -> Result<Track> {
    if let Some(credits) = library_artist_credits {
        return state
            .store
            .update_library_artist_credits(&track.id, credits);
    }
    let updated = state.store.update_track(&track)?;
    let recording = state.store.recording_id(&updated.id)?;
    let ids = state
        .store
        .list_track_files(&updated.id)?
        .into_iter()
        .filter(|asset| asset.recording_id == recording && asset.processing != "external-readonly")
        .map(|asset| asset.id)
        .collect::<Vec<_>>();
    if !ids.is_empty() {
        state.analysis.queue(Some(ids), true)?;
    }
    Ok(updated)
}
#[tauri::command]
async fn list_collections(state: State<'_, AppState>) -> Result<Vec<Collection>> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.list_collections())
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn list_deleted_collections(state: State<'_, AppState>) -> Result<Vec<Collection>> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.list_deleted_collections())
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
fn delete_collection(state: State<'_, AppState>, collection_id: String) -> Result<Collection> {
    let _library_write = state.store.try_library_write()?;
    state.store.delete_collection(&collection_id)
}
#[tauri::command]
fn restore_collection(state: State<'_, AppState>, collection_id: String) -> Result<Collection> {
    let _library_write = state.store.try_library_write()?;
    state.store.restore_collection(&collection_id)
}
#[tauri::command]
async fn create_collection(state: State<'_, AppState>, name: String) -> Result<Collection> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        let _library_write = store.try_library_write()?;
        store.create_collection(&name)
    })
    .await
    .map_err(|error| error.to_string())?
}
#[tauri::command]
fn rename_collection(
    state: State<'_, AppState>,
    collection_id: String,
    name: String,
) -> Result<Collection> {
    let _library_write = state.store.try_library_write()?;
    state.store.rename_collection(
        &playlist_sync::ensure_editable_collection(&state.store, &collection_id)?,
        &name,
    )
}
#[tauri::command]
fn remove_from_collection(
    state: State<'_, AppState>,
    collection_id: String,
    track_ids: Vec<String>,
) -> Result<String> {
    let _library_write = state.store.try_library_write()?;
    let target_id = playlist_sync::ensure_editable_collection(&state.store, &collection_id)?;
    state.store.remove_from_collection(&target_id, &track_ids)?;
    playlist_preferences::resync_favorite_flags_after_collection_change(&state.store, &target_id)?;
    Ok(target_id)
}
#[tauri::command]
async fn add_to_collection(
    state: State<'_, AppState>,
    collection_id: String,
    tracks: Vec<Track>,
) -> Result<()> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        let _library_write = store.try_library_write()?;
        let target_id = playlist_sync::ensure_editable_collection(&store, &collection_id)?;
        store.add_to_collection(&target_id, &tracks)?;
        playlist_preferences::resync_favorite_flags_after_collection_change(&store, &target_id)
    })
    .await
    .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn append_playlist_entries(
    state: State<'_, AppState>,
    collection_id: String,
    tracks: Vec<Track>,
) -> Result<()> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        let _library_write = store.try_library_write()?;
        let target_id = playlist_sync::ensure_editable_collection(&store, &collection_id)?;
        store.append_playlist_entries(&target_id, &tracks)
    })
    .await
    .map_err(|error| error.to_string())?
}
#[tauri::command]
fn merge_recordings(
    state: State<'_, AppState>,
    primary_id: String,
    other_ids: Vec<String>,
) -> Result<()> {
    state.store.merge_recordings(&primary_id, &other_ids)
}
#[tauri::command]
fn import_tracks(state: State<'_, AppState>, text: String, kind: String) -> Result<Vec<Track>> {
    imports::parse(&text, &kind)?
        .into_iter()
        .map(|t| state.store.save_track(&t))
        .collect()
}
#[tauri::command]
fn preview_import_tracks(text: String, kind: String) -> Result<Vec<Track>> {
    imports::parse(&text, &kind)
}
#[tauri::command]
async fn pick_import_audio_sources(
    app: tauri::AppHandle,
    source_kind: String,
) -> Result<Vec<String>> {
    use tauri_plugin_dialog::DialogExt;
    if !matches!(source_kind.as_str(), "files" | "folder") {
        return Err("Choose files or a folder".into());
    }
    let choose_folder = source_kind == "folder";
    let picker = app.clone();
    let selected = tauri::async_runtime::spawn_blocking(move || {
        let dialog = picker.dialog().file().set_title("Choose local audio");
        if choose_folder {
            dialog.blocking_pick_folder().map(|path| vec![path])
        } else {
            dialog
                .add_filter(
                    "Audio files",
                    &[
                        "mp3", "flac", "wav", "m4a", "aac", "ogg", "opus", "aiff", "wma",
                    ],
                )
                .blocking_pick_files()
        }
    })
    .await
    .map_err(|error| error.to_string())?;
    let Some(selected) = selected else {
        return Ok(Vec::new());
    };
    let paths = selected
        .into_iter()
        .map(|file| file.into_path().map_err(|error| error.to_string()))
        .collect::<Result<Vec<_>>>()?;
    let mut files = Vec::new();
    for path in paths {
        if !choose_folder {
            if path.is_file() && is_supported_import_audio(&path) {
                files.push(std::fs::canonicalize(path).map_err(|error| error.to_string())?);
            }
        } else {
            collect_import_audio_files(&path, 0, &mut files)?;
        }
        if files.len() > 1000 {
            return Err("A single import is limited to 1,000 audio files".into());
        }
    }
    files.sort();
    files.dedup();
    Ok(files
        .into_iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect())
}
pub(crate) fn is_supported_import_audio(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "mp3" | "flac" | "wav" | "m4a" | "aac" | "ogg" | "opus" | "aiff" | "wma"
            )
        })
}
fn collect_import_audio_files(
    directory: &std::path::Path,
    depth: usize,
    files: &mut Vec<std::path::PathBuf>,
) -> Result<()> {
    if depth > 8 {
        return Ok(());
    }
    let entries = std::fs::read_dir(directory).map_err(|error| error.to_string())?;
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        let kind = entry.file_type().map_err(|error| error.to_string())?;
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            collect_import_audio_files(&entry.path(), depth + 1, files)?;
        } else if kind.is_file() && is_supported_import_audio(&entry.path()) {
            files.push(std::fs::canonicalize(entry.path()).map_err(|error| error.to_string())?);
            if files.len() > 1000 {
                return Err("A single import is limited to 1,000 audio files".into());
            }
        }
    }
    Ok(())
}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct LocalAudioFileSeal {
    path: String,
    size_bytes: String,
    modified_ns: Option<String>,
    file_identity: String,
}
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct LocalAudioImportPreview {
    tracks: Vec<Track>,
    seals: Vec<LocalAudioFileSeal>,
}
fn local_audio_file_seal(path: &std::path::Path) -> Result<LocalAudioFileSeal> {
    let canonical = std::fs::canonicalize(path).map_err(|error| error.to_string())?;
    let metadata = std::fs::metadata(&canonical).map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("Choose an audio file".into());
    }
    let modified_ns = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos().to_string());
    #[cfg(unix)]
    let file_identity = {
        use std::os::unix::fs::MetadataExt;
        format!(
            "{}:{}:{}:{}",
            metadata.dev(),
            metadata.ino(),
            metadata.ctime(),
            metadata.ctime_nsec()
        )
    };
    #[cfg(not(unix))]
    let file_identity = canonical.to_string_lossy().into_owned();
    Ok(LocalAudioFileSeal {
        path: canonical.to_string_lossy().into_owned(),
        size_bytes: metadata.len().to_string(),
        modified_ns,
        file_identity,
    })
}
#[tauri::command]
async fn preview_local_audio_import(
    paths: Vec<String>,
    state: State<'_, AppState>,
) -> Result<LocalAudioImportPreview> {
    if paths.is_empty() || paths.len() > 1000 {
        return Err("Select between 1 and 1,000 audio files".into());
    }
    let settings = state.store.settings()?;
    let mut tracks = Vec::with_capacity(paths.len());
    let mut seals = Vec::with_capacity(paths.len());
    let mut seen = std::collections::HashSet::new();
    for selected in paths {
        let seal = local_audio_file_seal(std::path::Path::new(&selected))?;
        let path = std::path::PathBuf::from(&seal.path);
        if !is_supported_import_audio(&path) {
            continue;
        }
        let path_identity = format!(
            "{:x}",
            <sha2::Sha256 as sha2::Digest>::digest(seal.path.as_bytes())
        );
        if !seen.insert(path_identity.clone()) {
            continue;
        }
        let mut track = media::inspect_local_file(&path, &settings).await?;
        track.provider = "local".into();
        track.provider_id = path_identity.clone();
        track.id = format!("local-preview:{path_identity}");
        track.local_path = Some(path.to_string_lossy().into_owned());
        track.source_url.clear();
        tracks.push(track);
        seals.push(seal);
    }
    Ok(LocalAudioImportPreview { tracks, seals })
}
#[tauri::command]
async fn apply_local_audio_import(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    seals: Vec<LocalAudioFileSeal>,
) -> Result<Vec<Track>> {
    if seals.is_empty() || seals.len() > 1000 {
        return Err("Select between 1 and 1,000 audio files".into());
    }
    for seal in &seals {
        let current = local_audio_file_seal(std::path::Path::new(&seal.path))?;
        if current != *seal {
            return Err("A selected audio file changed after preview. Choose it again and review a fresh preview.".into());
        }
    }
    let mut tracks = Vec::with_capacity(seals.len());
    for seal in &seals {
        tracks.push(import_local_file_inner(&app, &state, &seal.path, Some(seal)).await?);
    }
    Ok(tracks)
}
#[tauri::command]
async fn search_tracks(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    query: String,
    provider_ids: Vec<String>,
) -> Result<Vec<Track>> {
    let query = query.trim();
    if query.is_empty() || query.chars().count() > 300 {
        return Err("Search must contain 1–300 characters".into());
    }
    let mut result = Vec::new();
    let mut errors = Vec::new();
    for id in provider_ids {
        match providers::provider(&id) {
            Ok(p) => match p.search_tracks(query).await {
                Ok(tracks) => {
                    for t in tracks {
                        result.push(state.store.cache_track(&t)?);
                    }
                }
                Err(e) => errors.push(e),
            },
            Err(e) => errors.push(e),
        }
    }
    let terms: Vec<_> = query
        .to_lowercase()
        .split_whitespace()
        .map(str::to_string)
        .collect();
    for t in state.store.list_tracks("all", None)? {
        let haystack = format!(
            "{} {} {} {}",
            t.artist,
            t.title,
            t.version.as_deref().unwrap_or(""),
            t.label.as_deref().unwrap_or("")
        )
        .to_lowercase();
        if terms.iter().all(|v| haystack.contains(v))
            && !result.iter().any(|v: &Track| v.id == t.id)
        {
            result.push(t)
        }
    }
    if !errors.is_empty() {
        let _ = app.emit("provider-warning", errors.join("; "));
    }
    if result.is_empty() && !errors.is_empty() {
        return Err(errors.join("; "));
    }
    Ok(result)
}
#[tauri::command]
async fn find_candidates(
    state: State<'_, AppState>,
    track: Track,
    provider_ids: Vec<String>,
    request_generation: Option<u64>,
) -> Result<Vec<Candidate>> {
    if let Some(generation) = request_generation {
        cancel_preview_warmup(&state.preview_warmup_cancel);
        return state
            .acquisition
            .find_preview_candidates(&track, &provider_ids, &state.store.settings()?, generation)
            .await;
    }
    state
        .acquisition
        .find_candidates(&track, &provider_ids, &state.store.settings()?)
        .await
}

#[tauri::command]
async fn browse_soulseek_directory(
    state: State<'_, AppState>,
    username: String,
    directory: String,
    request_id: String,
) -> Result<acquisition::SoulseekDirectoryBrowse> {
    let guard = state.provider_reads.begin(request_id)?;
    state
        .acquisition
        .browse_soulseek_directory(&username, &directory, guard.cancellation())
        .await
}

#[tauri::command]
async fn find_soulseek_album_candidates(
    state: State<'_, AppState>,
    tracks: Vec<Track>,
    request_id: String,
) -> Result<Vec<acquisition::SoulseekAlbumAssignment>> {
    let guard = state.provider_reads.begin(request_id)?;
    state
        .acquisition
        .find_soulseek_album_candidates(&tracks, guard.cancellation())
        .await
}

#[tauri::command]
async fn prepare_download_match_identity(
    state: State<'_, AppState>,
    track: Track,
    request_id: String,
) -> Result<()> {
    let guard = state.provider_reads.begin(request_id.clone())?;
    let cancel = guard.cancellation();
    if !crate::artist_alias_lookup::enabled()
        || !(track.provider == "spotify"
            || track.provider == "catalog"
                && matches!(
                    track.provenance["catalogProvider"].as_str(),
                    Some("musicbrainz" | "discogs")
                )
            || matches!(
                track.provider.as_str(),
                "beatport" | "traxsource" | "local" | "radio_song"
            ) && track.isrc.is_some())
    {
        return Ok(());
    }
    let deadline = playback_sources::PlaybackDeadline::after(std::time::Duration::from_secs(8));
    let trace = playback_sources::SourceTrace::new(Some(request_id), None, None);
    let _ = crate::artist_alias_lookup::lookup(
        &state.acquisition,
        &track,
        cancel.clone(),
        deadline,
        &trace,
    )
    .await;
    if *cancel.borrow() {
        return Err("Download identity preparation cancelled".into());
    }
    Ok(())
}

#[tauri::command]
async fn find_download_candidates(
    state: State<'_, AppState>,
    track: Track,
    provider_id: String,
    request_id: String,
) -> Result<Vec<Candidate>> {
    let guard = state.provider_reads.begin(request_id)?;
    let deadline = playback_sources::PlaybackDeadline::after(std::time::Duration::from_secs(22));
    state
        .acquisition
        .find_download_candidates_with_cached_aliases(
            &track,
            &provider_id,
            &state.store.settings()?,
            guard.cancellation(),
            deadline,
        )
        .await
}

#[tauri::command]
async fn search_audio_tracks(
    state: State<'_, AppState>,
    query: String,
    provider_ids: Vec<String>,
) -> Result<Vec<Track>> {
    state
        .acquisition
        .search_audio_tracks(&query, &provider_ids, &state.store.settings()?)
        .await
}
async fn resolve_with_candidate_audio_deadline<T>(
    deadline: playback_sources::PlaybackDeadline,
    stop: &tokio::sync::watch::Sender<bool>,
    future: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    match tokio::time::timeout_at(deadline.instant(), future).await {
        Ok(result) if !deadline.remaining().is_zero() => result,
        _ => {
            stop.send_replace(true);
            Err("Audio lookup exceeded the remaining playback startup budget".into())
        }
    }
}

#[tauri::command]
async fn resolve_candidate_audio(
    state: State<'_, AppState>,
    candidate: Candidate,
    request_generation: Option<u64>,
    track_id: Option<String>,
    track_context: Option<analysis_stream_selection::StreamMediaTrackContext>,
    budget_ms: Option<u64>,
    normalization_route_required: Option<bool>,
) -> Result<serde_json::Value> {
    let settings = state.store.settings()?;
    let transport_deadline =
        playback_sources::PlaybackDeadline::after(playback_request_budget(&settings, budget_ms));
    let registration =
        if let (Some(generation), Some(track_id)) = (request_generation, track_id.as_ref()) {
            state.webview_audio_transport.begin(generation)?;
            state.webview_audio_transcoder.cancel_older_than(generation);
            let mut gate = state
                .playback_resolution
                .lock()
                .map_err(|_| "Playback resolver unavailable")?;
            let started = gate.begin(generation)?;
            state.webview_identification.clear();
            Some((generation, track_id.clone(), started.0, started.1))
        } else {
            None
        };
    let (idle_stop, idle_cancel) = tokio::sync::watch::channel(false);
    let (stop, cancel) = registration
        .as_ref()
        .map(|(_, _, stop, cancel)| (stop, cancel.clone()))
        .unwrap_or((&idle_stop, idle_cancel));
    // Use the caller's remaining absolute deadline through extraction and relay
    // setup. Timing out this subscriber must not invalidate other cache users.
    let audio_result = resolve_with_candidate_audio_deadline(
        transport_deadline,
        stop,
        state
            .acquisition
            .resolve_preview_audio_cancelled(&candidate, &settings, cancel),
    )
    .await;
    let audio = match audio_result {
        Ok(audio) => audio,
        Err(error) => {
            if let Some((generation, _, stop, _)) = registration.as_ref() {
                if let Ok(mut gate) = state.playback_resolution.lock() {
                    gate.finish(*generation, stop);
                }
            }
            return Err(error);
        }
    };
    let verified_candidate_binding =
        registration
            .as_ref()
            .and_then(|(generation, track_id, _, _)| {
                candidate_audio_stream_binding(
                    *generation,
                    track_id,
                    track_context.as_ref(),
                    &candidate,
                    &audio,
                )
            });
    let detection_source_identity = verified_candidate_binding
        .as_ref()
        .and_then(|binding| {
            playing_track_detections::SourceIdentity::new(
                &binding.candidate.provider,
                &binding.candidate.id,
            )
            .map(|identity| identity.with_duration_seconds(binding.candidate.duration_seconds))
        })
        .or_else(|| {
            audio.resolved_provider_id.as_deref().and_then(|source_id| {
                playing_track_detections::SourceIdentity::new(&candidate.provider, source_id)
                    .map(|identity| identity.with_duration_seconds(audio.duration_seconds))
            })
        });
    let mut renderer_url = audio.url.clone();
    let mut hls_transport = false;
    let mut normalization_relay = false;
    if let Some((generation, track_id, _, cancel)) = registration.as_ref() {
        let source = native_output::AudioSource {
            input: audio.url.clone(),
            ffmpeg: tools::executable(&settings.ffmpeg_path, "ffmpeg"),
            headers: audio.headers.clone(),
            decoder_hint: Some(native_output::AudioSourceDecoderHint {
                mime_type: Some(audio.mime_type.clone()),
                codec: audio.codec.clone(),
                duration_seconds: audio.duration_seconds,
                content_length: audio.expected_content_length,
                has_video: audio.selected_format_has_video,
                decode_policy: crate::native_output::AudioSourceDecodePolicy::Automatic,
                decoder_fingerprint: None,
            }),

            cenc: None,
        };
        hls_transport = webview_audio_transport::is_hls(&source);
        if webview_audio_transport::needs_relay_for_normalization(
            &source,
            normalization_route_required.unwrap_or(false),
        ) {
            normalization_relay = true;
            renderer_url = match state
                .webview_audio_transport
                .register(
                    *generation,
                    track_id,
                    &source,
                    false,
                    transport_deadline,
                    cancel.clone(),
                )
                .await
            {
                Ok(url) => url,
                Err(error) => {
                    if let Some((generation, _, stop, _)) = registration.as_ref() {
                        if let Ok(mut gate) = state.playback_resolution.lock() {
                            gate.finish(*generation, stop);
                        }
                    }
                    return Err(error);
                }
            };
        }
    }
    let mut result = serde_json::json!({
        "kind": "audio", "url": renderer_url, "canSeek": true, "canVolume": true,
        "canAutoplay": true, "isExcerpt": false, "provider": candidate.provider,
        "title": candidate.title, "durationSeconds": audio.duration_seconds, "audioMimeType":if hls_transport { "application/vnd.apple.mpegurl".to_owned() } else { audio.mime_type }, "audioCodec":audio.codec,"audioBitrateKbps":audio.bitrate_kbps,
        "normalizationRoute":webview_audio_transport::normalization_route_capability(normalization_relay)
    });
    if let Some((generation, track_id, stop, cancel)) = registration {
        let mut gate = state
            .playback_resolution
            .lock()
            .map_err(|_| "Playback resolver unavailable")?;
        gate.finish(generation, &stop);
        if gate.generation == generation && !gate.stream_source_cancelled && !*cancel.borrow() {
            gate.resolved_stream_source = verified_candidate_binding;
            state.webview_identification.register(
                generation,
                track_id,
                crate::native_output::AudioSource {
                    input: audio.url.clone(),
                    ffmpeg: tools::executable(&settings.ffmpeg_path, "ffmpeg"),
                    headers: audio.headers.clone(),
                    decoder_hint: None,

                    cenc: None,
                },
                detection_source_identity,
                false,
                None,
            );
            result["sourceGeneration"] = serde_json::json!(generation);
        }
    }
    Ok(result)
}

fn candidate_audio_stream_binding(
    generation: u64,
    track_id: &str,
    track_context: Option<&analysis_stream_selection::StreamMediaTrackContext>,
    candidate: &Candidate,
    audio: &acquisition::PreviewAudio,
) -> Option<ResolvedStreamSourceBinding> {
    let context = track_context?;
    if context.id != track_id || context.has_playback_range {
        return None;
    }
    if candidate.provider == "monochrome" {
        // Monochrome's public track URL is itself the stable source identity;
        // its playback probe intentionally has no extractor session/title/id.
        // Bind only the exact finite resource that was accepted for playback.
        let source_id = candidate.id.strip_prefix("monochrome:")?;
        if !(17..=20).contains(&source_id.len())
            || !source_id.bytes().all(|byte| byte.is_ascii_digit())
            || crate::monochrome::validate_url(&candidate.url).is_err()
            || candidate.url != format!("https://tracks.monochrome.st/track/{source_id}")
            || audio.url != candidate.url
        {
            return None;
        }
        let duration = audio
            .duration_seconds
            .filter(|duration| duration.is_finite() && (8.0..=900.0).contains(duration))?;
        let track = context
            .clone()
            .into_sanitized_track(duration, "monochrome", &candidate.id)
            .ok()?;
        let recording_identity =
            analysis_stream_selection::stream_media_identity_fingerprint(&track)?;
        let candidate = Candidate {
            id: format!("monochrome:{source_id}"),
            provider: "monochrome".into(),
            url: format!("https://tracks.monochrome.st/track/{source_id}"),
            title: context.title.clone(),
            duration_seconds: Some(duration),
            permission: "unknown".into(),
            confidence: "review".into(),
            ..Candidate::default()
        };
        return Some(ResolvedStreamSourceBinding {
            generation,
            track_id: track_id.to_owned(),
            recording_identity,
            candidate,
        });
    }
    if candidate.provider != "youtube" {
        return None;
    }
    let video_id = candidate.id.strip_prefix("youtube:")?;
    if video_id.len() != 11
        || !video_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        || audio.resolved_provider_id.as_deref() != Some(video_id)
        || !audio.provider_session_current()
    {
        return None;
    }
    let title = audio.resolved_title.as_deref().filter(|title| {
        !title.trim().is_empty() && title.len() <= 512 && !title.chars().any(char::is_control)
    })?;
    let duration = audio
        .duration_seconds
        .filter(|duration| duration.is_finite() && (8.0..=900.0).contains(duration))?;
    let track = match context
        .clone()
        .into_sanitized_track(duration, "youtube", &candidate.id)
    {
        Ok(track) => track,
        Err(_) if context.artist.is_empty() => context
            .clone()
            .into_active_youtube_handoff_track(duration, &candidate.id)
            .ok()?,
        Err(_) => return None,
    };
    let recording_identity = analysis_stream_selection::stream_media_identity_fingerprint(&track)?;
    let candidate = Candidate {
        id: format!("youtube:{video_id}"),
        provider: "youtube".into(),
        url: format!("https://www.youtube.com/watch?v={video_id}"),
        title: title.to_owned(),
        duration_seconds: Some(duration),
        permission: "unknown".into(),
        confidence: "review".into(),
        ..Candidate::default()
    };
    Some(ResolvedStreamSourceBinding {
        generation,
        track_id: track_id.to_owned(),
        recording_identity,
        candidate,
    })
}

fn active_stream_candidate_for_context(
    gate: &PlaybackResolutionGate,
    generation: u64,
    track: &analysis_stream_selection::StreamMediaTrackContext,
    duration_seconds: f64,
    provider: &str,
    source_id: &str,
) -> Result<Option<Candidate>> {
    match track
        .clone()
        .into_sanitized_track(duration_seconds, provider, source_id)
    {
        Ok(sanitized) => {
            let identity = analysis_stream_selection::stream_media_identity_fingerprint(&sanitized);
            Ok(gate.stream_candidate_for(
                generation,
                &sanitized.id,
                identity.as_deref(),
                provider,
                source_id,
            ))
        }
        Err(strict_error) if provider == "youtube" => {
            let sanitized = track
                .clone()
                .into_active_youtube_handoff_track(duration_seconds, source_id)
                .map_err(|handoff_error| {
                    format!("Active YouTube handoff projection rejected: {handoff_error}")
                })?;
            let identity = analysis_stream_selection::stream_media_identity_fingerprint(&sanitized);
            let candidate = gate.stream_candidate_for(
                generation,
                &sanitized.id,
                identity.as_deref(),
                provider,
                source_id,
            );
            match candidate {
                Some(candidate) => Ok(Some(candidate)),
                None => Err(format!(
                    "Active YouTube source rejected: {}",
                    gate.stream_candidate_rejection_reason(
                        generation,
                        &sanitized.id,
                        identity.as_deref(),
                        provider,
                        source_id,
                    )
                )),
            }
        }
        Err(error) => Err(error),
    }
}

fn stream_media_cache_lookup_track(
    gate: &PlaybackResolutionGate,
    context: &analysis_stream_selection::StreamMediaTrackContext,
    duration_seconds: f64,
    provider: &str,
    source_id: &str,
) -> Result<Track> {
    match context
        .clone()
        .into_sanitized_track(duration_seconds, provider, source_id)
    {
        Ok(track) => Ok(track),
        Err(strict_error) if provider == "youtube" && gate.generation > 0 => {
            let leased_candidate = active_stream_candidate_for_context(
                gate,
                gate.generation,
                context,
                duration_seconds,
                provider,
                source_id,
            )
            .map_err(|_| strict_error.clone())?;
            if leased_candidate.is_none() {
                return Err(strict_error);
            }
            context
                .clone()
                .into_active_youtube_handoff_track(duration_seconds, source_id)
                .map_err(|_| strict_error)
        }
        Err(error) => Err(error.into()),
    }
}

fn playback_candidate_search_needed(native_enabled: bool, track: &Track) -> bool {
    !native_enabled
        && !matches!(track.provider.as_str(), "radio" | "youtube" | "soundcloud")
        && track.local_path.is_none()
        && track.playback_range.is_none()
}
fn check_playback_candidate_search_budget(
    cancelled: bool,
    deadline: playback_sources::PlaybackDeadline,
) -> Result<()> {
    if cancelled {
        return Err("Playback candidate preparation cancelled".into());
    }
    if deadline.remaining().is_zero() {
        return Err("Playback candidate preparation deadline expired".into());
    }
    Ok(())
}

fn playback_trace_is_enabled(value: Option<&str>) -> bool {
    value == Some("1")
}

fn upcoming_candidate_search_trace_payload(
    phase: &'static str,
    request_id: &str,
    provider: &str,
    elapsed_ms: u128,
    details: serde_json::Value,
) -> serde_json::Value {
    let provider = match provider {
        "youtube" | "soundcloud" | "monochrome" | "bandcamp" => provider,
        _ => "other",
    };
    serde_json::json!({
        "resolutionId":request_id,
        "nativeOperationId":null,
        "nativeSeekOperationId":null,
        "webviewGeneration":null,
        "sharedLookupId":null,
        "atUnixMs":chrono::Utc::now().timestamp_millis(),
        "elapsedMs":elapsed_ms,
        "phase":phase,
        "provider":provider,
        "details":details
    })
}

fn emit_upcoming_candidate_search_trace(
    enabled: bool,
    phase: &'static str,
    request_id: &str,
    provider: &str,
    elapsed_ms: u128,
    details: impl FnOnce() -> serde_json::Value,
) {
    if !enabled {
        return;
    }
    let payload =
        upcoming_candidate_search_trace_payload(phase, request_id, provider, elapsed_ms, details());
    eprintln!("burrata_playback_phase {}", payload);
}

// Queue-owned identity facts and raw candidate search only: no audio extraction,
// expiring URL resolution, probing or foreground deadline changes.
#[tauri::command]
async fn warm_playback_candidate_search(
    state: State<'_, AppState>,
    track: Track,
    request_id: String,
) -> Result<()> {
    let deadline = playback_sources::PlaybackDeadline::after(std::time::Duration::from_secs(8));
    let trace_enabled =
        playback_trace_is_enabled(std::env::var("BURRATA_PLAYBACK_TRACE").ok().as_deref());
    let trace_request_id = trace_enabled.then(|| request_id.clone());
    let guard = state.provider_reads.begin(request_id)?;
    let cancel = guard.cancellation();
    if *cancel.borrow() {
        return Err("Playback candidate preparation cancelled".into());
    }
    if !playback_candidate_search_needed(state.playback.native_enabled(), &track) {
        return Ok(());
    }
    let settings = state.store.settings()?;
    check_playback_candidate_search_budget(*cancel.borrow(), deadline)?;
    if playback_sources::source_resolution_is_pinned(&track, false, &settings, true) {
        return Ok(());
    }
    let provider = match settings.preferred_streaming_source.as_str() {
        "youtube" | "soundcloud" | "monochrome" => settings.preferred_streaming_source.clone(),
        _ => "youtube".to_owned(),
    };
    let started = std::time::Instant::now();
    if let Some(trace_request_id) = trace_request_id.as_deref() {
        emit_upcoming_candidate_search_trace(
            trace_enabled,
            "upcoming_candidate_search_start",
            trace_request_id,
            &provider,
            0,
            || serde_json::json!({"requestId":trace_request_id}),
        );
    }
    let trace = playback_sources::SourceTrace::new(trace_request_id.clone(), None, None);
    let search = crate::playback::warm_upcoming_playback_identity(
        &state.acquisition,
        &state.store,
        &track,
        &settings,
        std::slice::from_ref(&provider),
        cancel.clone(),
        deadline,
        &trace,
    )
    .await;
    let elapsed_ms = started.elapsed().as_millis();
    let (ok, result_count, cancelled, deadline_expired) = match &search {
        Ok(found) => (true, Some(*found), false, false),
        Err(error) => (
            false,
            None,
            error == "Cancelled",
            deadline.remaining().is_zero(),
        ),
    };
    if let Some(trace_request_id) = trace_request_id.as_deref() {
        emit_upcoming_candidate_search_trace(
            trace_enabled,
            "upcoming_candidate_search_end",
            trace_request_id,
            &provider,
            elapsed_ms,
            || {
                serde_json::json!({
                    "requestId":trace_request_id,
                    "ok":ok,
                    "resultCount":result_count,
                    "cancelled":cancelled,
                    "deadline":deadline_expired
                })
            },
        );
    }
    search?;
    // Keep the guard alive until the search settles so cancellation reaches the
    // loader, releases its cache gate and never drops an independent waiter.
    drop(guard);
    Ok(())
}

/// Persist the user's explicit "Play anyway" choice of the source offered
/// for a failed recording. The choice is user-chosen, not verified.
#[tauri::command]
fn choose_play_anyway_source(
    state: State<'_, AppState>,
    track_id: String,
    candidate_id: String,
) -> Result<serde_json::Value> {
    let offer =
        playback_sources::choose_play_anyway_source(&state.store, &track_id, &candidate_id)?;
    serde_json::to_value(offer).map_err(|error| error.to_string())
}

/// Forget a "Play anyway" choice so the recording is searched again.
#[tauri::command]
fn clear_user_chosen_playback_source(state: State<'_, AppState>, track_id: String) -> Result<()> {
    state.store.clear_user_chosen_playback_source(&track_id)
}

/// Progress of the background enrichment of tracks in user-created playlists.
#[tauri::command]
async fn get_playlist_enrichment_status(
    state: State<'_, AppState>,
) -> Result<playlist_enrichment::Status> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || playlist_enrichment::status(&store))
        .await
        .map_err(|error| error.to_string())
}

/// Turn the background playlist track enrichment on or off.
#[tauri::command]
async fn set_playlist_enrichment_enabled(
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<playlist_enrichment::Status> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        playlist_enrichment::set_enabled(&store, enabled)?;
        Ok(playlist_enrichment::status(&store))
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Pre-resolve the top visible MusicBrainz search results in the background
/// (setting-gated, bounded, cancelled by a new call or a play request).
#[tauri::command]
fn prepare_search_result_sources(state: State<'_, AppState>, tracks: Vec<Track>) -> Result<usize> {
    if tracks.len() > 200 {
        return Err("Too many search results to prepare".into());
    }
    Ok(search_result_preparation::schedule(
        state.acquisition.clone(),
        tracks,
    ))
}

// Resolve and validate the next WebView track while the current track is
// playing. AcquisitionManager retains the playable stream in its bounded,
// expiry-aware cache; playback resolution still obtains a fresh URL at handoff
// whenever the signed URL has expired or its TTL is unknown.
#[tauri::command]
async fn prepare_upcoming_playback_source(
    state: State<'_, AppState>,
    track: Track,
    request_id: String,
    handoff_in_ms: u64,
) -> Result<()> {
    if !state.playback.recovery_mode().allows_automatic_work() {
        return Ok(());
    }
    let trace_enabled =
        playback_trace_is_enabled(std::env::var("BURRATA_PLAYBACK_TRACE").ok().as_deref());
    let trace_request_id = trace_enabled.then(|| request_id.clone());
    let operation_id = format!("preparation:webview:{request_id}");
    let guard = state.provider_reads.begin(request_id)?;
    let cancel = guard.cancellation();
    if *cancel.borrow() {
        return Err("Upcoming playback preparation cancelled".into());
    }
    if !playback_candidate_search_needed(state.playback.native_enabled(), &track) {
        return Ok(());
    }
    let settings = state.store.settings()?;
    if playback_sources::source_resolution_is_pinned(&track, false, &settings, true) {
        return Ok(());
    }
    let budget = handoff_in_ms.clamp(
        50,
        playback_sources::NEXT_SOURCE_DISCOVERY_BUDGET.as_millis() as u64,
    );
    let handoff = tokio::time::Instant::now() + std::time::Duration::from_millis(budget);
    let started = std::time::Instant::now();
    let preferred = settings.preferred_streaming_source.as_str();
    if let Some(trace_request_id) = trace_request_id.as_deref() {
        emit_upcoming_candidate_search_trace(
            trace_enabled,
            "upcoming_source_preparation_start",
            trace_request_id,
            preferred,
            0,
            || {
                serde_json::json!({
                    "requestId":trace_request_id,
                    "preparationKind":"validated_playable_source",
                    "budgetMs":budget,
                })
            },
        );
    }
    let resolution = playback_sources::resolve_for_preload_until(
        &state.store,
        &state.acquisition,
        &track,
        None,
        cancel.clone(),
        operation_id,
        playback_sources::PreloadResolution::Scheduled { handoff },
    )
    .await;
    let elapsed_ms = started.elapsed().as_millis();
    let prepared_provider = resolution
        .as_ref()
        .ok()
        .and_then(|resolved| resolved.candidate.as_ref())
        .map(|candidate| candidate.provider.as_str())
        .unwrap_or(preferred);
    if let Some(trace_request_id) = trace_request_id.as_deref() {
        emit_upcoming_candidate_search_trace(
            trace_enabled,
            "upcoming_source_preparation_end",
            trace_request_id,
            prepared_provider,
            elapsed_ms,
            || {
                serde_json::json!({
                    "requestId":trace_request_id,
                    "preparationKind":"validated_playable_source",
                    "ok":resolution.is_ok(),
                    "cancelled":resolution.as_ref().is_err_and(|error| error == "Cancelled"),
                    "deadline":resolution.as_ref().is_err_and(|error| error.contains("deadline")),
                })
            },
        );
    }
    resolution.map(|_| ())
}

#[tauri::command]
async fn warm_track_previews(state: State<'_, AppState>, tracks: Vec<Track>) -> Result<()> {
    // Kept for older frontend clients. Browsing or selecting a row must not
    // launch speculative extraction/token/probe work beside actual playback.
    cancel_preview_warmup(&state.preview_warmup_cancel);
    if playback_trace_is_enabled(std::env::var("BURRATA_PLAYBACK_TRACE").ok().as_deref()) {
        eprintln!(
            "burrata_playback_phase {}",
            serde_json::json!({
                "phase":"browse_preview_warmup_skipped", "provider":"none",
                "details":{"reason":"eager_browse_preparation_disabled","trackCount":tracks.len().min(3)}
            })
        );
    }
    Ok(())
}

#[tauri::command]
async fn inspect_candidate(
    state: State<'_, AppState>,
    track: Track,
    candidate: Candidate,
) -> Result<Candidate> {
    state
        .acquisition
        .inspect_formats(&track, &candidate, &state.store.settings()?)
        .await
}
#[tauri::command]
fn assess_download_candidate(
    state: State<'_, AppState>,
    track: Track,
    candidate: Candidate,
) -> Result<download_verification::DownloadAssessment> {
    let assessment = download_verification::assess_with_saved_matching_settings(
        &state.store,
        &track,
        &candidate,
    )?;
    Ok(download_verification::DownloadAssessment::new(
        assessment, &track, &candidate,
    ))
}
#[tauri::command]
async fn enqueue_download(
    state: State<'_, AppState>,
    request: DownloadRequest,
) -> Result<DownloadJob> {
    state
        .acquisition
        .download(request, state.store.settings()?)
        .await
}
#[tauri::command]
async fn cancel_download(state: State<'_, AppState>, job_id: String) -> Result<()> {
    state.acquisition.cancel(&job_id).await
}
#[tauri::command]
async fn retry_download(state: State<'_, AppState>, job_id: String) -> Result<DownloadJob> {
    state
        .acquisition
        .retry(&job_id, state.store.settings()?)
        .await
}
#[tauri::command]
fn list_download_watches(state: State<'_, AppState>) -> Result<Vec<acquisition::DownloadWatch>> {
    state.acquisition.list_download_watches()
}
#[tauri::command]
async fn queue_download_watch(
    state: State<'_, AppState>,
    request: acquisition::DownloadWatchRequest,
) -> Result<acquisition::DownloadWatch> {
    state
        .acquisition
        .queue_download_watch(request, &state.store.settings()?)
        .await
}
#[tauri::command]
async fn control_download_watch(
    state: State<'_, AppState>,
    id: String,
    action: String,
) -> Result<()> {
    state.acquisition.control_download_watch(&id, &action).await
}
#[tauri::command]
async fn list_jobs(state: State<'_, AppState>) -> Result<Vec<DownloadJob>> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.list_jobs())
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
fn get_diagnostics(state: State<'_, AppState>) -> Vec<String> {
    state
        .diagnostics
        .lock()
        .map(|diagnostics| diagnostics.clone())
        .unwrap_or_default()
}
#[tauri::command]
fn get_playback_diagnostics_status() -> playback_diagnostics::DiagnosticsStatus {
    playback_diagnostics::status()
}
#[tauri::command]
fn set_playback_diagnostics_enabled(
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<playback_diagnostics::DiagnosticsStatus> {
    let mut settings = state.store.settings()?;
    settings.playback_diagnostics_enabled = enabled;
    state.store.save_settings(&settings)?;
    playback_diagnostics::set_enabled(enabled);
    Ok(playback_diagnostics::status())
}
#[tauri::command]
fn clear_playback_diagnostics() -> playback_diagnostics::DiagnosticsStatus {
    playback_diagnostics::clear()
}

/// A detected song is a lyrics identity hint only. Revalidate its owner and
/// observation against the active resource cache on every command invocation.
fn authorize_detected_lyrics_input(
    state: &AppState,
    snapshot: &serde_json::Value,
    mut visible: Option<lyrics::LyricsRequestInput>,
) -> Result<Option<lyrics::LyricsRequestInput>> {
    let Some(input) = visible.as_mut() else {
        return Ok(visible);
    };
    let Some(detection) = input.detection.as_ref() else {
        return Ok(visible);
    };
    if input.radio || detection.track_id.is_empty() || !detection.detected_at_seconds.is_finite() {
        return Err("Detected lyrics identity is invalid".into());
    }
    let key = current_detection_resource_key(
        state,
        detection.generation,
        detection.seek_serial,
        &detection.track_id,
    )?;
    if key.as_str() != detection.resource_key {
        return Err("Detected lyrics source changed".into());
    }
    let view = playing_track_detections::read(&state.store, &key)
        .map_err(|_| "Detected lyrics are no longer available")?;
    if !view.enabled || view.resource_key != detection.resource_key {
        return Err("Track detection is not active for this source".into());
    }
    let position =
        lyrics::detection_playback_position(&state.automation.playback_tracking_snapshot())
            .ok_or("Current playback position is unavailable")?;
    if !lyrics::active_detection_matches(
        &view.observations,
        position,
        &input.track_name,
        &input.artist_name,
        detection.detected_at_seconds,
    ) {
        return Err("Detected song is no longer current".into());
    }
    // Native chapter snapshots keep the set as the playback track; the
    // verified visible identity deliberately supplies the song metadata.
    let _ = snapshot;
    input.detected_track_verified = true;
    input.duration_seconds = 0.0;
    input.playback_range = None;
    Ok(visible)
}

fn current_lyrics_snapshot(state: &AppState) -> serde_json::Value {
    let snapshot = state.playback.snapshot_page(0, 1);
    let saved = lyrics_autoplay_metadata::lookup_id(&snapshot)
        .and_then(|id| state.store.get_track(id).ok().flatten());
    lyrics_autoplay_metadata::with_saved_metadata(snapshot, saved.as_ref())
}

#[tauri::command]
async fn get_current_youtube_transcript(
    state: State<'_, AppState>,
    video_id: String,
) -> Result<Option<youtube_transcript::Transcript>> {
    let current_upload = || {
        let snapshot = state.playback.snapshot_page(0, 1);
        let track = &snapshot["track"];
        let candidate = &snapshot["candidate"];
        track["provider"].as_str() == Some("youtube")
            && track["providerId"].as_str() == Some(video_id.as_str())
            && crate::acquisition::youtube_video_id(track["sourceUrl"].as_str().unwrap_or_default())
                .as_deref()
                == Some(video_id.as_str())
            && (candidate.is_null()
                || (candidate["provider"].as_str() == Some("youtube")
                    && crate::acquisition::youtube_video_id(
                        candidate["url"].as_str().unwrap_or_default(),
                    )
                    .as_deref()
                        == Some(video_id.as_str())))
    };
    if !current_upload() {
        return Err("The current YouTube video changed".into());
    }
    let settings = state.store.settings()?;
    let result = youtube_transcript::load(&video_id, &settings).await;
    if !current_upload() {
        return Err("The current YouTube video changed".into());
    }
    result
}

#[tauri::command]
async fn get_current_track_lyrics(
    state: State<'_, AppState>,
    visible_track: Option<lyrics::LyricsRequestInput>,
) -> Result<lyrics_discovery::Document> {
    let snapshot = current_lyrics_snapshot(&state);
    let visible_track = authorize_detected_lyrics_input(&state, &snapshot, visible_track)?;
    Ok(lyrics_discovery::current(&snapshot, visible_track, &state.store, &state.artists).await)
}
#[tauri::command]
async fn search_current_track_lyric_candidates(
    state: State<'_, AppState>,
    visible_track: Option<lyrics::LyricsRequestInput>,
) -> Result<lyrics_discovery::Page> {
    let snapshot = current_lyrics_snapshot(&state);
    let visible_track = authorize_detected_lyrics_input(&state, &snapshot, visible_track)?;
    Ok(lyrics_discovery::search(&snapshot, visible_track, &state.store, &state.artists).await)
}
#[tauri::command]
fn select_current_track_lyric_candidate(
    state: State<'_, AppState>,
    visible_track: Option<lyrics::LyricsRequestInput>,
    scope_id: String,
    candidate_id: String,
) -> Result<lyrics_discovery::Document> {
    let snapshot = current_lyrics_snapshot(&state);
    let visible_track = authorize_detected_lyrics_input(&state, &snapshot, visible_track)?;
    let result = lyrics_discovery::choose(&snapshot, visible_track, &scope_id, &candidate_id)?;
    lyrics_discovery::remember(&state.store, &scope_id, &candidate_id)?;
    Ok(result)
}
#[tauri::command]
async fn export_current_track_lyrics_text(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    visible_track: Option<lyrics::LyricsRequestInput>,
    source_hash: String,
    text: String,
) -> Result<serde_json::Value> {
    use tauri_plugin_dialog::DialogExt;
    if text.trim().is_empty() || text.len() > 131072 || text.contains('\0') {
        return Err("Lyrics text is empty or too large".into());
    }
    let snapshot = current_lyrics_snapshot(&state);
    let visible_track = authorize_detected_lyrics_input(&state, &snapshot, visible_track)?;
    let current =
        lyrics_discovery::current(&snapshot, visible_track, &state.store, &state.artists).await;
    if current.document.source_hash.as_deref() != Some(source_hash.as_str()) {
        return Err("Displayed lyrics changed; reload before exporting".into());
    }
    tokio::task::spawn_blocking(move || {
        let Some(file) = app
            .dialog()
            .file()
            .add_filter("Text", &["txt"])
            .set_file_name("lyrics.txt")
            .blocking_save_file()
        else {
            return Ok(serde_json::json!({"cancelled":true}));
        };
        let path = file
            .into_path()
            .map_err(|_| "Selected text path is unavailable".to_owned())?;
        std::fs::write(&path, text).map_err(|e| e.to_string())?;
        Ok(serde_json::json!({"cancelled":false}))
    })
    .await
    .map_err(|e| e.to_string())?
}
#[tauri::command]
async fn save_current_track_lyrics_to_file(
    state: State<'_, AppState>,
    visible_track: Option<lyrics::LyricsRequestInput>,
    source_hash: String,
) -> Result<serde_json::Value> {
    let snapshot = current_lyrics_snapshot(&state);
    let visible_track = authorize_detected_lyrics_input(&state, &snapshot, visible_track)?;
    if lyrics::detected_request(visible_track.as_ref()).is_some() {
        return Err(
            "Export detected song lyrics as text; they do not belong to the full recording file"
                .into(),
        );
    }
    let (scope, _, id) = lyrics_discovery::context(&snapshot, visible_track.clone())
        .ok_or("No current lyrics scope")?;
    let visible_path = visible_track.as_ref().and_then(|t| t.local_path.clone());
    let current = lyrics_discovery::current(
        &snapshot,
        visible_track.clone(),
        &state.store,
        &state.artists,
    )
    .await;
    if lyrics_discovery::context(&current_lyrics_snapshot(&state), visible_track)
        .map(|v| v.0)
        .as_deref()
        != Some(scope.as_str())
    {
        return Err("Playback changed before saving lyrics".into());
    }
    if current.document.source_hash.as_deref() != Some(source_hash.as_str())
        || !matches!(current.document.status.as_str(), "synced" | "unsynced")
    {
        return Err("Displayed lyrics changed; reload before saving".into());
    }
    let id = id.ok_or("No current track")?;
    let track = state
        .store
        .get_track(&id)?
        .ok_or("Current track unavailable")?;
    let path = snapshot["track"]["localPath"]
        .as_str()
        .filter(|_| {
            snapshot["engine"] == "native"
                && matches!(
                    snapshot["status"].as_str(),
                    Some("playing" | "paused" | "buffering")
                )
        })
        .or(visible_path.as_deref())
        .or(track.local_path.as_deref())
        .ok_or("Download this song before saving lyrics")?;
    let asset = state
        .store
        .get_asset_by_path(path)?
        .ok_or("Registered local file unavailable")?;
    if asset.recording_id != id || track.playback_range.is_some() {
        return Err("Lyrics must belong to the full selected audio file".into());
    }
    let text =
        lyrics::embedding_text(&current.document).ok_or("No source lyrics available to embed")?;
    let settings = state.store.settings()?;
    let _writer_lease = state.store.try_library_write()?;
    let updated=media::embed_lyrics(&asset,&settings,&text,serde_json::json!({"sourceHash":source_hash,"provider":current.document.provider,"credit":current.document.matched,"selectionNotice":current.selection_notice})).await?;
    state.store.save_lyric_asset(&updated, &asset.hash)?;
    if let Some(id) = updated.track.provenance["retagJournalId"].as_str() {
        media::acknowledge_retag_journal(&settings, id)?;
    }
    Ok(serde_json::json!({"saved":true,"assetId":updated.id}))
}
#[tauri::command]
async fn translate_current_track_lyrics(
    state: State<'_, AppState>,
    source_hash: String,
    lines: Vec<lyrics::LyricsLine>,
    visible_track: Option<lyrics::LyricsRequestInput>,
    line_start: Option<usize>,
    line_end: Option<usize>,
    use_fallback: Option<bool>,
) -> Result<lyrics_translation::LyricsTranslationResponse> {
    let snapshot = current_lyrics_snapshot(&state);
    let visible_track = authorize_detected_lyrics_input(&state, &snapshot, visible_track)?;
    let selected = lyrics_discovery::selected(&snapshot, visible_track.clone())
        .or_else(|| lyrics_discovery::remembered(&state.store, &snapshot, visible_track.clone()));
    let current = if let Some(selected) = selected {
        selected.document
    } else {
        lyrics::get_current_track_lyrics_with_catalog(
            &snapshot,
            visible_track,
            &state.store,
            &state.artists,
        )
        .await
    };
    if !matches!(current.status.as_str(), "synced" | "unsynced") {
        return Err("Current playback does not have available lyrics to translate".into());
    }
    if !lyrics::displayed_document_matches(&current, &source_hash, &lines) {
        return Err("Current lyrics changed; reload them before translating".into());
    }
    let current_lines = current
        .lines
        .ok_or("Current playback does not have translatable lyrics")?;
    let manager = state.connections.clone();
    let connection = tokio::task::spawn_blocking(move || {
        if use_fallback.unwrap_or(false) {
            manager.lyrics_translation_using_fallback()
        } else {
            manager.lyrics_translation()
        }
    })
    .await
    .map_err(|error| error.to_string())??
    .ok_or("Lyrics translation is disabled in Connections")?;
    match (line_start, line_end) {
        (None, None) => {
            lyrics_translation::translate_current_document(connection, source_hash, current_lines)
                .await
        }
        (Some(start), Some(end)) => {
            lyrics_translation::translate_current_chunk(
                connection,
                source_hash,
                current_lines,
                start,
                end,
            )
            .await
        }
        _ => Err("Incomplete lyric translation batch".into()),
    }
}

#[tauri::command]
async fn lookup_media_context(
    state: State<'_, AppState>,
    request: media_context_lookup::MediaContextRequest,
) -> Result<media_context_lookup::MediaContextResponse> {
    let permit = media_context_lookup::acquire_lookup_permit()?;
    let manager = state.connections.clone();
    let connection = tokio::task::spawn_blocking(move || manager.media_context_connection())
        .await
        .map_err(|_| "Could not read AI context settings")??;
    media_context_lookup::lookup_media_context_with_permit(connection, request, permit).await
}

#[tauri::command]
async fn export_playback_diagnostics(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    tester_observations: Option<serde_json::Value>,
) -> Result<serde_json::Value> {
    use tauri_plugin_dialog::DialogExt;
    let settings = state.store.settings()?;
    let diagnostics = playback_diagnostics::export();
    let mut playback_context = playback_diagnostics_context::project(
        &state.playback.snapshot_page(0, 1),
        tools::target_triple(),
    );
    if let Some(observations) = tester_observations
        .as_ref()
        .and_then(serde_json::Value::as_object)
    {
        let mut safe = serde_json::Map::new();
        for (key, allowed) in [
            ("browserPlayback", &["not_tested", "works", "fails"][..]),
            (
                "alternateNetworkPlayback",
                &["not_tested", "works", "fails"][..],
            ),
            ("vpn", &["unknown", "enabled", "disabled"][..]),
        ] {
            if let Some(value) = observations
                .get(key)
                .and_then(serde_json::Value::as_str)
                .filter(|value| allowed.contains(value))
            {
                safe.insert(key.into(), serde_json::json!(value));
            }
        }
        if let Some(context) = playback_context.as_object_mut() {
            context.insert("testerObservations".into(), serde_json::Value::Object(safe));
        }
    }
    let count = diagnostics.status.event_count + diagnostics.status.native_event_count;
    let binary_identity =
        tauri::async_runtime::spawn_blocking(playback_diagnostics::current_executable_fingerprint)
            .await
            .unwrap_or_else(
                |_| serde_json::json!({"status":"unavailable","reason":"worker_unavailable"}),
            );
    #[cfg(target_os = "macos")]
    let os_version = {
        let mut command = tokio::process::Command::new("/usr/bin/sw_vers");
        command.arg("-productVersion").kill_on_drop(true);
        tokio::time::timeout(std::time::Duration::from_secs(2), command.output())
            .await
            .ok()
            .and_then(|output| output.ok())
            .filter(|output| output.status.success())
            .and_then(|output| String::from_utf8(output.stdout).ok())
            .and_then(|value| playback_diagnostics_context::safe_os_version(&value))
    };
    #[cfg(not(target_os = "macos"))]
    let os_version: Option<String> = None;
    let helpers = acquisition::check_dependencies(&settings).await.into_iter().map(|dependency| {
        let version = dependency.version.as_deref().and_then(playback_diagnostics::numeric_helper_version);
        serde_json::json!({"availabilityState":if dependency.name == "yt-dlp-ejs" { "unknown" } else if dependency.available { "available" } else { "unavailable" },"name":dependency.name,"available":if dependency.name == "yt-dlp-ejs" { None } else { Some(dependency.available) },"version":version})
    }).collect::<Vec<_>>();
    let configured = |names: &[&str]| {
        names
            .iter()
            .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
    };
    let network_environment = serde_json::json!({
        "httpProxyConfigured":configured(&["HTTP_PROXY", "http_proxy"]),
        "httpsProxyConfigured":configured(&["HTTPS_PROXY", "https_proxy"]),
        "allProxyConfigured":configured(&["ALL_PROXY", "all_proxy"]),
        "noProxyConfigured":configured(&["NO_PROXY", "no_proxy"]),
        "customCaConfigured":configured(&["SSL_CERT_FILE", "SSL_CERT_DIR", "REQUESTS_CA_BUNDLE", "CURL_CA_BUNDLE"]),
        "systemProxyChecked":false, "streamProbesUseProxy":false
    });
    let mut report = serde_json::json!({"diagnosticRevision":4,"networkEnvironment":network_environment,"diagnosticCoverage":{"publicSourcePages":true,"redactedExtractorErrors":true,"streamAuthorizationIndicators":true,"externalComparisons":"not_run"},"appVersion":env!("CARGO_PKG_VERSION"),"platform":std::env::consts::OS,"osVersion":os_version,"architecture":std::env::consts::ARCH,"targetTriple":tools::target_triple(),"runtimePlayback":playback_context,"helpers":helpers,"settings":{"matchingLevel":settings.matching_level,"primaryStreamingSource":(["youtube","soundcloud","monochrome"].into_iter().find(|provider| *provider == settings.preferred_streaming_source)),"fallbackEnabled":settings.streaming_fallback_enabled,"fallbackSources":settings.streaming_fallback_sources.iter().filter(|provider| matches!(provider.as_str(),"youtube"|"soundcloud"|"monochrome")).take(3).collect::<Vec<_>>(),"fallbackDelayMs":settings.streaming_fallback_delay_ms,"startupTimeoutSeconds":settings.playback_startup_timeout_seconds,"bandcampFallbackEnabled":settings.bandcamp_fallback_enabled,"overridePlaylistTrackUrls":settings.override_playlist_track_urls},"playback":diagnostics});
    report["buildProvenance"] = serde_json::json!({"executable":binary_identity});
    report["settings"]["flexibleMatching"] =
        serde_json::to_value(settings.flexible_matching).unwrap_or(serde_json::Value::Null);
    report["diagnosticCoverage"]["nativeTimeline"] = serde_json::json!(true);
    report["diagnosticCoverage"]["physicalAudio"] = serde_json::json!("not_captured");
    report["diagnosticCoverage"]["deviceIdentity"] = serde_json::json!("not_collected");
    report["diagnosticCoverage"]["powerSleepWakeEvents"] = serde_json::json!("not_collected");
    tauri::async_runtime::spawn_blocking(move || {
        let picked = app
            .dialog()
            .file()
            .set_title("Export playback diagnostic report")
            .add_filter("JSON report", &["json"])
            .set_file_name("burrata-playback-diagnostics.json")
            .blocking_save_file();
        let Some(picked) = picked else {
            return Ok(serde_json::json!({"cancelled":true}));
        };
        let path = picked
            .into_path()
            .map_err(|_| "Chosen report path is unavailable".to_owned())?;
        let bytes = serde_json::to_vec_pretty(&report)
            .map_err(|_| "Could not serialize diagnostic report".to_owned())?;
        std::fs::write(&path, bytes).map_err(|_| "Could not write diagnostic report".to_owned())?;
        Ok(serde_json::json!({"cancelled":false,"path":path.to_string_lossy(),"eventCount":count}))
    })
    .await
    .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn get_settings(state: State<'_, AppState>) -> Result<Settings> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.settings())
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn get_live_bpm(
    state: State<'_, AppState>,
) -> Result<Option<playback::LiveBpmPlaybackEstimate>> {
    state.playback.live_bpm().await
}
#[tauri::command]
async fn get_live_playback_estimates(
    state: State<'_, AppState>,
) -> Result<Option<playback::LivePlaybackEstimates>> {
    state.playback.live_playback_estimates().await
}

#[tauri::command]
async fn get_playback_waveform(
    state: State<'_, AppState>,
    start_seconds: Option<f64>,
    duration_seconds: Option<f64>,
) -> Result<pcm_tap::ObservedWaveform> {
    let playback = state.playback.clone();
    tauri::async_runtime::spawn_blocking(move || {
        playback.waveform_snapshot(
            start_seconds.unwrap_or(0.0),
            duration_seconds.unwrap_or(0.0),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}
#[tauri::command]
fn get_cached_stream_analysis(
    state: State<'_, AppState>,
    track_id: String,
    generation: u64,
) -> Option<stream_analysis::WholeTrackAnalysis> {
    state.playback.cached_stream_analysis(&track_id, generation)
}

#[tauri::command]
fn save_settings(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    settings: Settings,
) -> Result<()> {
    settings.validate_playback_startup_timeout()?;
    settings.validate_playback_preferences()?;
    if !matches!(settings.theme.as_str(), "dark" | "light" | "system") {
        return Err("Invalid theme".into());
    }
    if !matches!(
        settings.preferred_streaming_source.as_str(),
        "youtube" | "soundcloud" | "monochrome"
    ) {
        return Err("Choose Monochrome, YouTube or SoundCloud as the streaming source".into());
    }
    if !source_fallback::DOWNLOAD_SOURCE_PROVIDERS
        .contains(&settings.preferred_download_source.as_str())
    {
        return Err(
            "Choose YouTube, SoundCloud, Soulseek, Monochrome or Bandcamp as the download source"
                .into(),
        );
    }
    source_fallback::validate(&settings)?;
    if settings.playlist_directories.len() > 32
        || settings
            .playlist_directories
            .iter()
            .any(|root| !Path::new(root).is_absolute())
    {
        return Err("Playlist folders must be absolute paths (at most 32 folders)".into());
    }
    if settings.preview_delay_ms > 5000 {
        return Err("Preview delay must be at most 5000 ms".into());
    }
    let previous = state.store.settings()?;
    if previous.music_directory != settings.music_directory
        && state.store.list_jobs()?.iter().any(|j| {
            matches!(
                j.state.as_str(),
                "queued"
                    | "waiting_for_peer"
                    | "downloading"
                    | "validating"
                    | "tagging"
                    | "publishing"
                    | "finalizing"
            )
        })
    {
        return Err("Wait for active downloads to finish or cancel them before changing the music directory".into());
    }
    if !settings.music_directory.is_empty() {
        let path = Path::new(&settings.music_directory);
        if !path.is_absolute() {
            return Err("Music directory must be an absolute path".into());
        }
        std::fs::create_dir_all(path).map_err(|e| format!("Cannot create music directory: {e}"))?;
        app.asset_protocol_scope()
            .allow_directory(path, true)
            .map_err(|e| e.to_string())?;
    }
    persist_application_settings(&state, &previous, &settings)
}

#[tauri::command]
fn reset_application_settings(state: State<'_, AppState>) -> Result<Settings> {
    let _permit = state.store.try_library_write()?;
    let previous = state.store.settings()?;
    let settings = backup_state::reset_application_preferences(previous.clone());
    persist_application_settings(&state, &previous, &settings)?;
    state.store.settings()
}

fn persist_application_settings(
    state: &AppState,
    previous: &Settings,
    settings: &Settings,
) -> Result<()> {
    if !settings.background_source_preparation {
        source_preparation::yield_to_playback();
    }
    state.store.save_settings(settings)?;
    if previous.crossfade_enabled != settings.crossfade_enabled
        || previous.soft_next_enabled != settings.soft_next_enabled
        || previous.soft_track_selection_enabled != settings.soft_track_selection_enabled
        || previous.crossfade_seconds != settings.crossfade_seconds
        || previous.matching_level != settings.matching_level
        || previous.flexible_matching != settings.flexible_matching
    {
        state.playback.crossfade_settings_changed();
    }
    playback_diagnostics::set_enabled(settings.playback_diagnostics_enabled);
    Ok(())
}
#[tauri::command]
async fn get_song_radio(
    state: State<'_, AppState>,
    track: Track,
    candidate: Candidate,
    limit: Option<usize>,
    persist: Option<bool>,
) -> Result<radio::SongRadioResult> {
    let mut result = radio::start_song_radio(
        &track,
        &candidate,
        &state.store.settings()?,
        limit.unwrap_or(25),
    )
    .await?;
    if persist.unwrap_or(true) {
        result.tracks = result
            .tracks
            .iter()
            .map(|track| state.store.cache_track(track))
            .collect::<Result<Vec<_>>>()?;
    }
    Ok(result)
}
#[tauri::command]
async fn check_dependencies(state: State<'_, AppState>) -> Result<Vec<Dependency>> {
    Ok(acquisition::check_dependencies(&state.store.settings()?).await)
}
#[tauri::command]
async fn list_track_files(state: State<'_, AppState>, track_id: String) -> Result<Vec<LocalAsset>> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.list_track_files(&track_id))
        .await
        .map_err(|error| error.to_string())?
}
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct TrackInfoFile {
    #[serde(flatten)]
    asset: LocalAsset,
    presence: &'static str,
}

#[tauri::command]
async fn list_track_info_files(
    state: State<'_, AppState>,
    track_id: String,
) -> Result<Vec<TrackInfoFile>> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        store.list_track_files(&track_id).map(|files| {
            files
                .into_iter()
                .map(|asset| {
                    let presence = match std::fs::metadata(&asset.path) {
                        Ok(metadata) if metadata.is_file() => "present",
                        Ok(_) => "missing",
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => "missing",
                        Err(_) => "unverified",
                    };
                    TrackInfoFile { asset, presence }
                })
                .collect()
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn locate_missing_track_file(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    track_id: String,
    asset_id: String,
    path: String,
) -> Result<()> {
    let store = state.store.clone();
    let app_for_emit = app.clone();
    let tid = track_id.clone();
    tokio::task::spawn_blocking(move || {
        let (path, _size_bytes, hash) =
            library_files::validate_relocated_audio_file(Path::new(&path))?;
        store.locate_missing_track_file(&tid, &asset_id, &path.to_string_lossy(), &hash)?;
        app_for_emit
            .asset_protocol_scope()
            .allow_file(&path)
            .map_err(|error| error.to_string())?;
        if let Ok(Some(updated)) = store.get_track(&tid) {
            let _ = app_for_emit.emit("library-updated", &updated);
        }
        Ok(())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn remove_missing_track_file_record(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    track_id: String,
    asset_id: String,
) -> Result<()> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        store.remove_missing_track_file_record(&track_id, &asset_id)?;
        if let Ok(Some(updated)) = store.get_track(&track_id) {
            let _ = app.emit("library-updated", &updated);
        }
        Ok(())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
fn set_preferred_track_file(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    track_id: String,
    asset_id: String,
) -> Result<Track> {
    let track = state.store.set_preferred_track_file(&track_id, &asset_id)?;
    let _ = app.emit("library-updated", &track);
    Ok(track)
}
#[tauri::command]
fn set_remote_playlist_write_sync_enabled(
    state: State<'_, AppState>,
    provider: String,
    enabled: bool,
) -> Result<bool> {
    state
        .remote_playlists
        .set_write_sync_enabled(&provider, enabled)
}
#[tauri::command]
async fn remote_playlist_connection_status(
    state: State<'_, AppState>,
    provider: String,
) -> Result<remote_playlists::RemoteProviderStatus> {
    state.remote_playlists.connection_status(&provider).await
}
#[tauri::command]
async fn connect_remote_playlist_provider(
    state: State<'_, AppState>,
    provider: String,
) -> Result<remote_playlists::RemoteProviderStatus> {
    state.remote_playlists.connect(&provider).await
}
#[tauri::command]
fn disconnect_remote_playlist_provider(
    state: State<'_, AppState>,
    provider: String,
) -> Result<remote_playlists::RemoteProviderStatus> {
    state.remote_playlists.disconnect(&provider)
}
#[tauri::command]
async fn list_remote_playlists(
    state: State<'_, AppState>,
    provider: String,
    owner_id: Option<String>,
    cursor: Option<String>,
    request_id: Option<String>,
) -> Result<remote_playlists::RemotePlaylistPage> {
    state
        .provider_reads
        .run(request_id, || async {
            state
                .remote_playlists
                .list_playlists(&provider, owner_id.as_deref(), cursor.as_deref())
                .await
        })
        .await
}
#[tauri::command]
async fn browse_remote_playlist(
    state: State<'_, AppState>,
    provider: String,
    playlist_id: String,
    cursor: Option<String>,
    request_id: Option<String>,
) -> Result<remote_playlists::RemotePlaylistBrowsePage> {
    state
        .provider_reads
        .run(request_id, || async {
            state
                .remote_playlists
                .browse_playlist(&provider, &playlist_id, cursor.as_deref())
                .await
        })
        .await
}
#[tauri::command]
async fn browse_youtube_channel_videos(
    state: State<'_, AppState>,
    owner_id: String,
    cursor: Option<String>,
    limit: Option<usize>,
    request_id: Option<String>,
) -> Result<youtube_channel::YoutubeChannelVideosPage> {
    state
        .provider_reads
        .run(request_id, || async {
            let settings = state.store.settings()?;
            youtube_channel::browse_youtube_channel_videos(
                &owner_id,
                cursor.as_deref(),
                limit,
                &settings,
            )
            .await
        })
        .await
}
#[tauri::command]
async fn browse_remote_artist(
    state: State<'_, AppState>,
    artist_id: String,
    cursor: Option<String>,
    request_id: Option<String>,
) -> Result<remote_playlists::RemoteArtistBrowsePage> {
    state
        .provider_reads
        .run(request_id, || async {
            state
                .remote_playlists
                .browse_artist(&artist_id, cursor.as_deref())
                .await
        })
        .await
}
#[tauri::command]
async fn browse_remote_artist_tracks(
    state: State<'_, AppState>,
    artist_id: String,
    cursor: Option<String>,
    request_id: Option<String>,
) -> Result<remote_playlists::RemoteArtistTracksPage> {
    state
        .provider_reads
        .run(request_id, || async {
            state
                .remote_playlists
                .browse_artist_tracks(&artist_id, cursor.as_deref())
                .await
        })
        .await
}
#[tauri::command]
async fn browse_spotify_track(
    state: State<'_, AppState>,
    track_id: String,
    listing_id: Option<String>,
    artist_name: Option<String>,
) -> Result<Track> {
    let navigation = listing_id.as_deref().zip(artist_name.as_deref());
    if let Some((listing_id, artist_name)) = navigation {
        if let Some(saved) = state.store.get_library_track(listing_id)? {
            if saved.provider == "spotify"
                && saved.provider_id == track_id
                && saved.artist == artist_name
                && remote_playlists::spotify_navigation_catalog(
                    &saved.provenance["spotifyNavigationCredits"],
                    &track_id,
                    artist_name,
                )
                .is_some()
            {
                return Ok(saved);
            }
        }
    }
    let remote = state
        .remote_playlists
        .get_remote_track("spotify", &track_id)
        .await?;
    if let Some((listing_id, artist_name)) = navigation {
        if let Some(credits) = remote_playlists::spotify_navigation_catalog(
            &remote.provenance["catalog"],
            &track_id,
            artist_name,
        ) {
            let _ = state.store.cache_spotify_artist_navigation(
                listing_id,
                &track_id,
                artist_name,
                credits,
            );
        }
    }
    Ok(remote)
}
#[tauri::command]
async fn browse_remote_album_tracks(
    state: State<'_, AppState>,
    album_id: String,
    cursor: Option<String>,
    request_id: Option<String>,
) -> Result<remote_playlists::RemoteAlbumTracksPage> {
    state
        .provider_reads
        .run(request_id, || async {
            state
                .remote_playlists
                .browse_album_tracks(&album_id, cursor.as_deref())
                .await
        })
        .await
}
#[tauri::command]
async fn prepare_spotify_recording_crosswalk(
    state: State<'_, AppState>,
    track_id: String,
    album_id_hint: Option<String>,
    music_brainz_recording_id_hint: Option<String>,
    request_id: String,
) -> Result<serde_json::Value> {
    if track_id.len() != 22 || !track_id.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return Err("A Spotify track ID must contain exactly 22 letters or digits".into());
    }
    if request_id.len() != 36 || uuid::Uuid::parse_str(&request_id).is_err() {
        return Err("Remote read request ID must be a UUID".into());
    }
    if album_id_hint
        .as_deref()
        .is_some_and(|id| id.len() != 22 || !id.bytes().all(|byte| byte.is_ascii_alphanumeric()))
    {
        return Err("A Spotify album hint must contain exactly 22 letters or digits".into());
    }
    if album_id_hint.is_some() && music_brainz_recording_id_hint.is_some() {
        return Err("Choose either an album hint or a MusicBrainz recording hint".into());
    }
    if music_brainz_recording_id_hint
        .as_deref()
        .is_some_and(|id| !artist_credit_aliases::valid_musicbrainz_recording_id(id))
    {
        return Err("A MusicBrainz recording hint must be a valid recording ID".into());
    }

    let guard = state.provider_reads.begin(request_id)?;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    if let Some(recording_id) = music_brainz_recording_id_hint.as_deref() {
        let status = tokio::time::timeout_at(
            deadline,
            state
                .remote_playlists
                .prepare_spotify_artist_credit_crosswalk(
                    &state.artists,
                    &track_id,
                    recording_id,
                    deadline,
                    guard.cancellation(),
                ),
        )
        .await
        .map_err(|_| "Spotify recording verification exceeded its 30-second limit".to_owned())??;
        drop(guard);
        return serde_json::to_value(status)
            .map_err(|_| "Recording credit crosswalk serialization failed".to_owned());
    }
    let occurrence = tokio::time::timeout_at(
        deadline,
        state.remote_playlists.prepare_spotify_recording_crosswalk(
            &state.artists,
            &track_id,
            album_id_hint.as_deref(),
            deadline,
            guard.cancellation(),
        ),
    )
    .await
    .map_err(|_| "Spotify recording verification exceeded its 30-second limit".to_owned())??;
    drop(guard);

    Ok(serde_json::json!({
        "verified": true,
        "spotifyTrackId": occurrence.spotify_track_id,
        "spotifyAlbumId": occurrence.spotify_album_id,
        "spotifyPosition": occurrence.spotify_position,
        "musicbrainzReleaseId": occurrence.musicbrainz_release_id,
        "musicbrainzRecordingId": occurrence.musicbrainz_recording_id,
        "musicbrainzTrackId": occurrence.musicbrainz_track_id,
        "mediumPosition": occurrence.medium_position,
        "mediumTrackPosition": occurrence.medium_track_position,
    }))
}
#[tauri::command]
async fn search_remote_playlists(
    state: State<'_, AppState>,
    provider: String,
    query: String,
    kind: Option<String>,
    cursor: Option<String>,
    request_id: Option<String>,
) -> Result<remote_playlists::RemotePlaylistPage> {
    state
        .provider_reads
        .run(request_id, || async {
            state
                .remote_playlists
                .search(&provider, &query, kind.as_deref(), cursor.as_deref())
                .await
        })
        .await
}
#[tauri::command]
fn cancel_remote_read(state: State<'_, AppState>, request_id: String) -> Result<bool> {
    Ok(state.provider_reads.cancel(&request_id))
}
#[tauri::command]
async fn repair_spotify_durations_public(
    state: State<'_, AppState>,
) -> Result<remote_playlists::SpotifyDurationRepairResult> {
    state
        .remote_playlists
        .repair_spotify_durations_public()
        .await
}
#[tauri::command]
fn cancel_public_spotify_duration_repair(state: State<'_, AppState>) -> Result<bool> {
    state
        .remote_playlists
        .cancel_public_spotify_duration_repair()
}
#[tauri::command]
fn public_spotify_duration_repair_running(state: State<'_, AppState>) -> bool {
    state
        .remote_playlists
        .public_spotify_duration_repair_running()
}
#[tauri::command]
async fn list_remote_playlist_bindings(
    state: State<'_, AppState>,
    provider: Option<String>,
) -> Result<Vec<remote_playlists::RemotePlaylistBindingStatus>> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let remote_playlists = state.remote_playlists.clone();
    tokio::task::spawn_blocking(move || remote_playlists.list_bindings(provider.as_deref()))
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
fn import_remote_playlists(
    state: State<'_, AppState>,
    provider: String,
    playlist_ids: Vec<String>,
) -> Result<remote_playlists::RemotePlaylistJobStatus> {
    state
        .remote_playlists
        .import_playlists(&provider, playlist_ids)
}
#[tauri::command]
fn get_remote_playlist_import_job(
    state: State<'_, AppState>,
    job_id: String,
) -> Result<remote_playlists::RemotePlaylistJobStatus> {
    state.remote_playlists.import_job_status(&job_id)
}
#[tauri::command]
fn cancel_remote_playlist_import(
    state: State<'_, AppState>,
    job_id: String,
) -> Result<remote_playlists::RemotePlaylistJobStatus> {
    state.remote_playlists.cancel_import(&job_id)
}
#[tauri::command]
async fn refresh_remote_playlist_binding(
    state: State<'_, AppState>,
    binding_id: String,
) -> Result<remote_playlists::RemotePlaylistImportItem> {
    state.remote_playlists.refresh(&binding_id).await
}
#[tauri::command]
async fn get_remote_playlist_sync_preview(
    state: State<'_, AppState>,
    binding_id: String,
    reviewed_matches: Option<Vec<remote_playlists::ReviewedRemoteTrackMatch>>,
) -> Result<remote_playlists::RemotePlaylistSyncPreview> {
    state
        .remote_playlists
        .get_sync_preview(&binding_id, reviewed_matches)
        .await
}
#[tauri::command]
async fn search_remote_playlist_writeback_candidates(
    state: State<'_, AppState>,
    binding_id: String,
    local_track_id: String,
) -> Result<remote_playlists::RemotePlaylistTrackMatches> {
    state
        .remote_playlists
        .search_remote_playlist_writeback_candidates(&binding_id, &local_track_id)
        .await
}
#[tauri::command]
async fn apply_remote_playlist_sync_preview(
    state: State<'_, AppState>,
    preview_id: String,
    changes: Option<remote_playlists::RemotePlaylistSyncChanges>,
) -> Result<remote_playlists::RemotePlaylistSyncPreview> {
    state
        .remote_playlists
        .apply_sync_preview(&preview_id, changes)
        .await
}
#[tauri::command]
async fn list_assets(state: State<'_, AppState>) -> Result<Vec<LocalAsset>> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.list_assets())
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn preview_download_reorganization(
    state: State<'_, AppState>,
) -> Result<Vec<media::DownloadMovePreview>> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        let settings = store.settings()?;
        media::preview_registered_download_moves(&store, &settings)
    })
    .await
    .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn apply_download_reorganization(
    state: State<'_, AppState>,
    request: media::DownloadMoveRequest,
) -> Result<()> {
    let guard = media::lock_asset_retag(&request.asset_id).await;
    let playback = state.playback.clone();
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        let _guard = guard;
        let snapshot = playback.snapshot();
        if matches!(
            snapshot["status"].as_str(),
            Some("playing" | "buffering" | "paused" | "resolving")
        ) {
            return Err("Stop playback before moving a download".into());
        }
        let settings = store.settings()?;
        media::apply_download_move(&store, &settings, request)
    })
    .await
    .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn get_asset_by_id(
    state: State<'_, AppState>,
    asset_id: String,
) -> Result<Option<LocalAsset>> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.get_asset_by_id(&asset_id))
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn list_assets_for_paths(
    state: State<'_, AppState>,
    paths: Vec<String>,
) -> Result<Vec<LocalAsset>> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.list_assets_for_paths(&paths))
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn list_assets_by_ids(
    state: State<'_, AppState>,
    asset_ids: Vec<String>,
) -> Result<Vec<LocalAsset>> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.list_assets_by_ids(&asset_ids))
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn list_asset_artist_matches_page(
    state: State<'_, AppState>,
    names: Vec<String>,
    limit: usize,
    offset: usize,
) -> Result<serde_json::Value> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        let (items, total) = store.list_asset_artist_matches_page(&names, limit, offset)?;
        Ok(serde_json::json!({
            "items": items,
            "total": total,
            "limit": limit.clamp(1, 200),
            "offset": offset,
        }))
    })
    .await
    .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn list_artist_local_assets_page(
    state: State<'_, AppState>,
    names: Vec<String>,
    limit: usize,
    offset: usize,
    query: Option<String>,
    sort_field: Option<String>,
    direction: Option<String>,
    min_duration_seconds: Option<u32>,
    max_duration_seconds: Option<u32>,
    availability: Option<String>,
) -> Result<serde_json::Value> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        let (items, total, sort_availability) = store.list_artist_local_assets_page(
            &names,
            limit,
            offset,
            query.as_deref(),
            sort_field.as_deref(),
            direction.as_deref(),
            min_duration_seconds,
            max_duration_seconds,
            availability.as_deref(),
        )?;
        Ok(serde_json::json!({
            "items": items,
            "total": total,
            "limit": limit.clamp(1, 200),
            "offset": offset,
            "sortAvailability": sort_availability,
        }))
    })
    .await
    .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn match_artist_playback_sources(
    state: State<'_, AppState>,
    artist_names: Vec<String>,
    source_tracks: Vec<Track>,
) -> Result<Vec<Option<LocalAsset>>> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        store.match_artist_playback_sources(&artist_names, &source_tracks)
    })
    .await
    .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn list_track_files_for_recordings(
    state: State<'_, AppState>,
    recording_ids: Vec<String>,
) -> Result<Vec<storage::TrackFilesForRecording>> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.list_track_files_for_recordings(&recording_ids))
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn count_assets(state: State<'_, AppState>) -> Result<usize> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.count_assets())
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
async fn get_analysis_status_for_assets(
    state: State<'_, AppState>,
    asset_ids: Vec<String>,
) -> Result<Vec<serde_json::Value>> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let analysis = state.analysis.clone();
    tokio::task::spawn_blocking(move || analysis.status_for_assets(&asset_ids).map_err(Into::into))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn get_loudness_settings(
    state: State<'_, AppState>,
) -> Result<loudness_manager::LoudnessSettings> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let playback = state.playback.clone();
    tokio::task::spawn_blocking(move || playback.loudness_settings())
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
fn set_loudness_settings(
    state: State<'_, AppState>,
    settings: loudness_manager::LoudnessSettings,
) -> Result<loudness_manager::LoudnessStatus> {
    state.playback.set_loudness_settings(settings)
}

#[tauri::command]
fn get_loudness_decision_for_asset(
    state: State<'_, AppState>,
    asset_id: String,
    range: loudness::AudioRange,
    album_resource: Option<loudness::LoudnessResourceIdentity>,
) -> Result<loudness_manager::LoudnessStatus> {
    state
        .playback
        .loudness_decision_for_registered_asset(&asset_id, range, album_resource)
}

#[tauri::command]
fn set_loudness_album_context(
    state: State<'_, AppState>,
    resource: Option<loudness::LoudnessResourceIdentity>,
) -> Result<()> {
    state.playback.set_loudness_album_context(resource)
}

#[tauri::command]
fn start_loudness_analysis(
    state: State<'_, AppState>,
    asset_ids: Vec<String>,
    inter_track_gaps_seconds: Option<Vec<f64>>,
) -> Result<String> {
    let is_album = inter_track_gaps_seconds.is_some();
    let valid_count = if is_album {
        (2..=200).contains(&asset_ids.len())
    } else {
        (1..=50).contains(&asset_ids.len())
    };
    if !valid_count {
        return Err(if is_album {
            "Select 2–200 local tracks for an album programme analysis".into()
        } else {
            "Select 1–50 local tracks for loudness analysis".into()
        });
    }
    if asset_ids
        .iter()
        .collect::<std::collections::HashSet<_>>()
        .len()
        != asset_ids.len()
    {
        return Err("Selected loudness assets must be unique".into());
    }
    if inter_track_gaps_seconds.as_ref().is_some_and(|gaps| {
        gaps.len() + 1 != asset_ids.len() || gaps.iter().any(|gap| !gap.is_finite() || *gap != 0.0)
    }) {
        return Err("Album analysis currently requires zero-gap queue boundaries".into());
    }
    let store = state.store.clone();
    let analysis_settings = store.settings()?;
    let ffmpeg = tools::executable(&analysis_settings.ffmpeg_path, "ffmpeg");
    let ffprobe = tools::executable(&analysis_settings.ffprobe_path, "ffprobe");
    let job_id = uuid::Uuid::new_v4().to_string();
    let (cancel, cancel_rx) = tokio::sync::watch::channel(false);
    state.loudness_analysis_jobs.insert(
        loudness_manager::LoudnessAnalysisJobStatus {
            job_id: job_id.clone(),
            status: "queued".into(),
            total: asset_ids.len(),
            completed: 0,
            error: None,
            resource: None,
        },
        cancel,
    )?;
    let jobs = state.loudness_analysis_jobs.clone();
    let accepted_job_id = job_id.clone();
    spawn_loudness_analysis_task(async move {
        let _ = jobs.update(&job_id, |status| status.status = "running".into());
        if let Some(gaps) = inter_track_gaps_seconds {
            let result = loudness_manager::analyze_selected_album(
                store,
                asset_ids.clone(),
                gaps,
                ffmpeg,
                ffprobe,
                cancel_rx,
            )
            .await;
            let _ = jobs.update(&job_id, |status| match result {
                Ok(record) => {
                    status.completed = status.total;
                    status.resource = Some(record.resource);
                    status.status = "completed".into();
                }
                Err(error) if error.contains("cancelled") => status.status = "cancelled".into(),
                Err(error) => {
                    status.status = "failed".into();
                    status.error = Some(error);
                }
            });
        } else {
            for asset_id in asset_ids {
                let was_cancelled = { *cancel_rx.borrow() };
                if was_cancelled {
                    let _ = jobs.update(&job_id, |status| status.status = "cancelled".into());
                    return;
                }
                let result = loudness_manager::analyze_selected_assets(
                    store.clone(),
                    vec![asset_id],
                    ffmpeg.clone(),
                    ffprobe.clone(),
                    cancel_rx.clone(),
                )
                .await;
                match result {
                    Ok(_) => {
                        let _ = jobs.update(&job_id, |status| status.completed += 1);
                    }
                    Err(error) if error.contains("cancelled") => {
                        let _ = jobs.update(&job_id, |status| status.status = "cancelled".into());
                        return;
                    }
                    Err(error) => {
                        let _ = jobs.update(&job_id, |status| {
                            status.status = "failed".into();
                            status.error = Some(error);
                        });
                        return;
                    }
                }
            }
            let _ = jobs.update(&job_id, |status| status.status = "completed".into());
        }
    });
    Ok(accepted_job_id)
}

fn spawn_loudness_analysis_task(task: impl std::future::Future<Output = ()> + Send + 'static) {
    // This command is synchronous and may run on a Tauri command thread without
    // a Tokio thread-local context. Tauri owns the application runtime.
    tauri::async_runtime::spawn(task);
}

#[cfg(test)]
mod loudness_task_launcher_tests {
    use super::spawn_loudness_analysis_task;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn synchronous_command_launcher_works_without_tokio_context() {
        let (finished, wait) = mpsc::channel();
        std::thread::spawn(move || {
            spawn_loudness_analysis_task(async move {
                let _ = finished.send(());
            });
        })
        .join()
        .expect("synchronous launcher thread should not panic");

        wait.recv_timeout(Duration::from_secs(5))
            .expect("Tauri runtime should execute task without a Tokio caller context");
    }
}

#[tauri::command]
fn get_loudness_analysis_status(
    state: State<'_, AppState>,
    job_id: String,
) -> Result<loudness_manager::LoudnessAnalysisJobStatus> {
    state.loudness_analysis_jobs.status(&job_id)
}

#[tauri::command]
fn cancel_loudness_analysis(state: State<'_, AppState>, job_id: String) -> Result<()> {
    state.loudness_analysis_jobs.cancel(&job_id)
}
#[tauri::command]
fn start_local_waveform_analysis(
    state: State<'_, AppState>,
    asset_id: String,
    expected_hash: String,
    bin_count: usize,
) -> Result<String> {
    let settings = state.store.settings()?;
    state.waveform_analysis_jobs.start(
        state.store.clone(),
        asset_id,
        expected_hash,
        bin_count,
        tools::executable(&settings.ffmpeg_path, "ffmpeg"),
    )
}
#[tauri::command]
fn get_local_waveform_analysis_status(
    state: State<'_, AppState>,
    job_id: String,
) -> Result<waveform_analysis::WaveformJobStatus> {
    state.waveform_analysis_jobs.status(&job_id)
}
#[tauri::command]
fn cancel_local_waveform_analysis(state: State<'_, AppState>, job_id: String) -> Result<()> {
    state.waveform_analysis_jobs.cancel(&job_id)
}
#[tauri::command]
async fn get_local_waveform_analysis(
    state: State<'_, AppState>,
    asset_id: String,
    expected_hash: String,
    bin_count: usize,
) -> Result<Option<waveform_analysis::LocalWaveform>> {
    waveform_analysis::cached_waveform(state.store.clone(), asset_id, expected_hash, bin_count)
        .await
}
#[tauri::command]
async fn read_analysis_cache_record(
    state: State<'_, AppState>,
    namespace: String,
    key: String,
) -> Result<Option<serde_json::Value>> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || store.read_analysis_cache_record(&namespace, &key))
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
fn write_analysis_cache_record(
    state: State<'_, AppState>,
    namespace: String,
    key: String,
    payload: serde_json::Value,
    recording_id: Option<String>,
) -> Result<()> {
    state
        .store
        .write_analysis_cache_record(&namespace, &key, &payload, recording_id.as_deref())
}
#[tauri::command]
async fn import_local_file(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    path: String,
) -> Result<Track> {
    import_local_file_inner(&app, &state, &path, None).await
}
async fn import_local_file_inner(
    app: &tauri::AppHandle,
    state: &AppState,
    selected_path: &str,
    expected_seal: Option<&LocalAudioFileSeal>,
) -> Result<Track> {
    let path = std::fs::canonicalize(selected_path).map_err(|e| e.to_string())?;
    if !path.is_file() || !is_supported_import_audio(&path) {
        return Err("Choose a supported audio file".into());
    }
    if let Some(expected) = expected_seal {
        if local_audio_file_seal(&path)? != *expected {
            return Err("A selected audio file changed after preview. Choose it again and review a fresh preview.".into());
        }
    }
    let settings = state.store.settings()?;
    let mut t = media::inspect_local_file(&path, &settings).await?;
    let hash = hash_path(&path)?;
    if let Some(expected) = expected_seal {
        if local_audio_file_seal(&path)? != *expected {
            return Err("A selected audio file changed while it was being imported. Review a fresh preview.".into());
        }
    }
    t.provider = "local".into();
    t.provider_id = hash.clone();
    t.id = format!("local:{hash}");
    t.local_path = Some(path.to_string_lossy().into_owned());
    t.source_url = format!("local:{hash}");
    let a = LocalAsset {
        sample_rate: None,
        channels: None,
        bit_depth: None,
        duration_seconds: None,
        size_bytes: None,
        bitrate_origin: None,
        id: uuid::Uuid::new_v4().to_string(),
        recording_id: t.id.clone(),
        path: path.to_string_lossy().into_owned(),
        hash,
        source_codec: t.provenance["codec"].as_str().unwrap_or("unknown").into(),
        final_codec: t.provenance["codec"].as_str().unwrap_or("unknown").into(),
        source_bitrate: t.provenance["bitrateKbps"].as_f64(),
        final_bitrate: t.provenance["bitrateKbps"].as_f64(),
        processing: "existing-local-file".into(),
        track: t.clone(),
    };
    if let Some(existing) = state.store.find_asset_by_hash(&a.hash)? {
        return Ok(existing.track);
    }
    state.store.save_asset(&a)?;
    app.asset_protocol_scope()
        .allow_file(path)
        .map_err(|e| e.to_string())?;
    state
        .store
        .get_track(&t.id)?
        .ok_or_else(|| "Imported track disappeared".into())
}
#[tauri::command]
async fn export_mp3(state: State<'_, AppState>, asset_id: String) -> Result<LocalAsset> {
    let a = state
        .store
        .get_asset_by_id(&asset_id)?
        .ok_or("Asset not found")?;
    let _writer_lease = state.store.try_library_write()?;
    let a = media::export_mp3(&a, &state.store.settings()?).await?;
    state.store.save_asset(&a)?;
    media::acknowledge_publication(&state.store.settings()?, &a.id)?;
    Ok(a)
}
#[tauri::command]
async fn get_playlist_hierarchy(
    state: State<'_, AppState>,
) -> Result<playlist_hierarchy::PlaylistHierarchy> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || playlist_hierarchy::load(&store))
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
fn save_playlist_hierarchy(
    state: State<'_, AppState>,
    hierarchy: playlist_hierarchy::PlaylistHierarchy,
) -> Result<playlist_hierarchy::PlaylistHierarchy> {
    let _library_write = state.store.try_library_write()?;
    playlist_hierarchy::save(&state.store, &hierarchy)
}
#[tauri::command]
fn place_imported_playlist_items(
    state: State<'_, AppState>,
    collection_id: String,
    folder_path: String,
    section_name: String,
    occurrence_count: usize,
) -> Result<playlist_hierarchy::PlaylistHierarchy> {
    let _library_write = state.store.try_library_write()?;
    playlist_hierarchy::place_imported_items(
        &state.store,
        &collection_id,
        &folder_path,
        &section_name,
        occurrence_count,
    )
}
#[tauri::command]
fn preview_portable_playlist_export(
    state: State<'_, AppState>,
    collection_id: String,
    options: portable_playlist::PlaylistExportOptions,
) -> Result<portable_playlist::PlaylistExportPreview> {
    playlist_sync::preview_portable_playlist_export(&state.store, &collection_id, &options)
}
#[tauri::command]
fn render_portable_playlist_export(
    state: State<'_, AppState>,
    collection_id: String,
    options: portable_playlist::PlaylistExportOptions,
) -> Result<String> {
    playlist_sync::render_portable_playlist_export(&state.store, &collection_id, &options)
}
#[tauri::command]
fn export_portable_playlist(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    collection_id: String,
    options: portable_playlist::PlaylistExportOptions,
) -> Result<String> {
    let fallback_download_dir = (options.purpose == portable_playlist::PlaylistPurpose::Share)
        .then(|| app.path().download_dir().ok())
        .flatten();
    playlist_sync::export_portable_playlist_path_with_fallback(
        &state.store,
        &collection_id,
        &options,
        fallback_download_dir.as_deref(),
    )
}
#[tauri::command]
async fn preview_portable_playlist_import(
    state: State<'_, AppState>,
    text: String,
    options: playlist_sync::PortablePlaylistImportOptions,
) -> Result<playlist_sync::PortablePlaylistImportPreview> {
    let settings = state.store.settings()?;
    playlist_sync::preview_portable_playlist_import_with_options(
        &state.store,
        &state.acquisition,
        &settings,
        &text,
        options,
    )
    .await
}
#[tauri::command]
async fn apply_portable_playlist_import(
    state: State<'_, AppState>,
    text: String,
    preview_id: String,
    expected_source_hash: String,
    destination_name: Option<String>,
    destination_folder_path: Option<String>,
    provider_selections: Vec<playlist_sync::PortablePlaylistProviderSelection>,
) -> Result<playlist_files::LocalPlaylistImport> {
    let settings = state.store.settings()?;
    playlist_sync::apply_portable_playlist_import_with_providers(
        &state.store,
        &state.acquisition,
        &settings,
        &text,
        &preview_id,
        &expected_source_hash,
        destination_name.as_deref(),
        destination_folder_path.as_deref(),
        &provider_selections,
    )
    .await
}
#[tauri::command]
async fn resolve_portable_playback_candidate(
    state: State<'_, AppState>,
    track: Track,
) -> Result<Option<Candidate>> {
    let settings = state.store.settings()?;
    let (_cancel, receiver) = tokio::sync::watch::channel(false);
    playlist_sync::resolve_portable_playback_candidate(
        &state.store,
        &state.acquisition,
        &track,
        &settings,
        receiver,
    )
    .await
}
#[tauri::command]
fn preview_playlist_mirror_migration(
    state: State<'_, AppState>,
    collection_id: String,
) -> Result<playlist_sync::PlaylistMirrorMigrationPreview> {
    playlist_sync::preview_playlist_mirror_migration(
        &state.store,
        &state.store.settings()?,
        &collection_id,
    )
}
#[tauri::command]
fn migrate_playlist_mirror_v1(
    state: State<'_, AppState>,
    collection_id: String,
    expected_source_hash: String,
) -> Result<String> {
    playlist_sync::migrate_playlist_mirror_v1(&state.store, &collection_id, &expected_source_hash)
}
#[tauri::command]
fn preview_history_playlist_export(
    state: State<'_, AppState>,
    options: portable_playlist::PlaylistExportOptions,
) -> Result<portable_playlist::PlaylistExportPreview> {
    playlist_sync::preview_history_export(&state.history, &options)
}
#[tauri::command]
fn render_history_playlist_export(
    state: State<'_, AppState>,
    options: portable_playlist::PlaylistExportOptions,
) -> Result<String> {
    playlist_sync::render_history_export(&state.history, &options)
}
#[tauri::command]
async fn get_history_mirror_options(
    state: State<'_, AppState>,
) -> Result<playlist_sync::HistoryMirrorOptions> {
    // Store reads run on the blocking pool so lock waits never freeze the main thread.
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || playlist_sync::get_history_mirror_options(&store))
        .await
        .map_err(|error| error.to_string())?
}
#[tauri::command]
fn set_history_mirror_options(
    state: State<'_, AppState>,
    options: playlist_sync::HistoryMirrorOptions,
) -> Result<playlist_sync::HistoryMirrorOptions> {
    playlist_sync::set_history_mirror_options(&state.store, options)
}
#[tauri::command]
async fn preview_restored_playlist_sync(
    state: State<'_, AppState>,
) -> Result<playlist_sync::RestoredSyncResumePreview> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        playlist_sync::preview_restored_playlist_sync(&store, &store.settings()?)
    })
    .await
    .map_err(|error| error.to_string())?
}
#[tauri::command]
fn resume_reviewed_restored_playlist_sync(
    state: State<'_, AppState>,
    review_token: String,
) -> Result<()> {
    playlist_sync::resume_reviewed_restored_playlist_sync(
        &state.store,
        &state.store.settings()?,
        &review_token,
    )
}
#[tauri::command]
fn resume_history_playlist_mirror(state: State<'_, AppState>) -> Result<String> {
    playlist_sync::resume_history_mirror(&state.store, &state.history, &state.store.settings()?)
}
#[tauri::command]
fn export_playlist(state: State<'_, AppState>, collection_id: String) -> Result<String> {
    playlist_sync::export_playlist_path(&state.store, &state.store.settings()?, &collection_id)
}
#[tauri::command]
fn resume_playlist_mirror(state: State<'_, AppState>, collection_id: String) -> Result<String> {
    playlist_sync::resume_playlist_mirror(&state.store, &state.store.settings()?, &collection_id)
}
#[tauri::command]
fn copy_playlist(state: State<'_, AppState>, collection_id: String) -> Result<Collection> {
    let _library_write = state.store.try_library_write()?;
    let id = playlist_sync::ensure_editable_collection(&state.store, &collection_id)?;
    state
        .store
        .list_collections()?
        .into_iter()
        .find(|item| item.id == id)
        .ok_or("Playlist not found".into())
}
#[tauri::command]
fn export_mixxx_playlist(
    state: State<'_, AppState>,
    collection_id: String,
) -> Result<playlist_sync::MixxxPlaylistExport> {
    playlist_sync::export_mixxx_playlist(&state.store, &state.store.settings()?, &collection_id)
}
#[tauri::command]
fn move_playlist_entry(
    state: State<'_, AppState>,
    collection_id: String,
    from: usize,
    to: usize,
) -> Result<String> {
    let _library_write = state.store.try_library_write()?;
    let id = playlist_sync::ensure_editable_collection(&state.store, &collection_id)?;
    let mut tracks = state.store.list_tracks("collection", Some(&id))?;
    if from >= tracks.len() || to >= tracks.len() {
        return Err("Playlist position is out of range".into());
    }
    let track = tracks.remove(from);
    tracks.insert(to, track);
    state.store.replace_playlist_entries(&id, &tracks)?;
    Ok(id)
}
#[tauri::command]
async fn open_in_file_manager(state: State<'_, AppState>, path: String) -> Result<()> {
    let settings = state.store.settings()?;
    let registered = state.store.get_asset_by_path(&path)?.is_some()
        || (!settings.music_directory.is_empty()
            && Path::new(&path).starts_with(&settings.music_directory));
    if !registered {
        return Err("This path is not in the Burrata music library".into());
    }
    media::open_in_file_manager(Path::new(&path)).await
}
#[tauri::command]
async fn open_external_url(url: String) -> Result<()> {
    let u = url::Url::parse(&url).map_err(|e| e.to_string())?;
    if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none() || !u.username().is_empty()
    {
        return Err("Only HTTP(S) provider pages can be opened".into());
    }
    #[cfg(target_os = "linux")]
    let mut c = tokio::process::Command::new("xdg-open");
    #[cfg(target_os = "macos")]
    let mut c = tokio::process::Command::new("open");
    #[cfg(target_os = "windows")]
    let mut c = {
        let mut c = tokio::process::Command::new("rundll32.exe");
        c.arg("url.dll,FileProtocolHandler");
        c
    };
    let status = c
        .arg(u.as_str())
        .status()
        .await
        .map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err("Cannot open provider page".into())
    }
}
pub(crate) fn hash_path(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(format!("{:x}", h.finalize()))
}

fn webview_media_event_trace_enabled(value: Option<&str>) -> bool {
    value == Some("1")
}

fn webview_media_event_trace_script() -> &'static str {
    if webview_media_event_trace_enabled(
        std::env::var("BURRATA_WEBVIEW_MEDIA_EVENT_TRACE")
            .ok()
            .as_deref(),
    ) {
        "try{sessionStorage.setItem('burrata.webviewMediaEventDiagnostics','1')}catch{}"
    } else {
        ""
    }
}

/// A second launch (e.g. the OS opening a Spotify link) hands its arguments to
/// the running app instead of starting another one. Isolated development and
/// qualification launches set BURRATA_MULTI_INSTANCE=1 so they can run beside
/// the user's app with their own profile.
fn app_builder() -> tauri::Builder<tauri::Wry> {
    let builder = tauri::Builder::default();
    if std::env::var("BURRATA_MULTI_INSTANCE").is_ok_and(|value| value == "1") {
        return builder;
    }
    builder.plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
        }
        if let Some(link) = launch_spotify_link(argv.into_iter().skip(1)) {
            let _ = app.emit_to("main", "open-spotify-link", link);
        }
    }))
}

/// Mark entry into the desktop executable before CLI mode selection.
#[doc(hidden)]
pub fn mark_process_start() {
    startup_phases::begin();
}

pub fn run() {
    startup_phases::begin();
    // Opt-in diagnostic; default builds install no logger and alter no protocol behavior.
    artwork_protocol_trace::initialize();
    if let Some(link) = launch_spotify_link(std::env::args().skip(1)) {
        if let Ok(mut pending) = LAUNCH_SPOTIFY_LINK.lock() {
            *pending = Some(link);
        }
    }
    #[cfg(target_os = "linux")]
    let witness_stream = Arc::new(std::sync::Mutex::new(None));
    #[cfg(target_os = "linux")]
    let setup_witness = witness_stream.clone();
    #[cfg(target_os = "linux")]
    let bootstrap = if cfg!(feature = "recovery-package-qualification") {
        match recovery_supervisor_linux::enter() {
            Ok(recovery_supervisor_linux::Entry::Direct) => None,
            Ok(recovery_supervisor_linux::Entry::Child(bootstrap)) => Some(bootstrap),
            Ok(recovery_supervisor_linux::Entry::Supervised(status)) => {
                std::process::exit(status.code().unwrap_or(1));
            }
            Err(error) => {
                eprintln!("Recovery supervisor: {error}");
                std::process::exit(1);
            }
        }
    } else {
        None
    };
    let mut context = tauri::generate_context!();
    if let Some(main_window) = context
        .config_mut()
        .app
        .windows
        .iter_mut()
        .find(|window| window.label == "main")
    {
        // Windows keeps native drag/drop disabled so HTML file reordering remains available.
        main_window.drag_drop_enabled = !cfg!(target_os = "windows");
    }
    app_builder()
        .append_invoke_initialization_script(webview_media_event_trace_script())
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            let backup_frontend_preference_session_id = uuid::Uuid::new_v4().to_string();
            let startup_trace = std::env::var("BURRATA_STARTUP_TRACE").is_ok_and(|value| value == "1");
            let startup_started = std::time::Instant::now();
            let startup_mark = |phase: &str| {
                if startup_trace {
                    eprintln!("[startup] phase={} elapsed_ms={}", phase, startup_started.elapsed().as_millis());
                }
            };
            startup_mark("setup.begin");
            let import_drops = Arc::new(import_drop::ImportDropRegistry::default());
            if let Some(main_window) = app.get_webview_window("main") {
                startup_phases::mark(startup_phases::Phase::WindowCreated);
                let registry = import_drops.clone();
                let event_window = main_window.clone();
                main_window.on_window_event(move |event| {
                    if let tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop {
                        paths,
                        position,
                        ..
                    }) = event
                    {
                        let token = registry.register(paths);
                        let payload = import_drop::ImportFileDropEvent {
                            token: token.clone(),
                            kind: import_drop::event_kind_hint(paths),
                            coordinate_space: import_drop::native_drop_coordinate_space(),
                            position: import_drop::DropPoint {
                                // The event declares whether native units are logical or physical.
                                x: position.x,
                                y: position.y,
                            },
                        };
                        if event_window.emit("import-file-drop", payload).is_err() {
                            registry.discard(&token);
                        }
                    }
                });
            }
            app.manage(shutdown_signal::install(app.handle().clone())?);
            let resources=release_resource_root(app.handle()).map_err(std::io::Error::other)?;
            tools::initialize(resources.clone());

            let override_data_dir = std::env::var_os("BURRATA_APP_DATA");
            let default_profile = override_data_dir.is_none();
            let dir = override_data_dir.map(PathBuf::from).unwrap_or(app.path().app_data_dir()?);
            std::fs::create_dir_all(&dir)?;
            let dir = std::fs::canonicalize(&dir)?;
            // Tauri restart starts its replacement process before this process
            // exits. Keep the profile locked until process teardown so a
            // restored database pair is never swapped under open writers.
            let profile_lock = backup_manager::acquire_profile_lock(&dir)
                .map_err(std::io::Error::other)?;
            #[cfg(target_os = "linux")]
            let recovered_qualified_restore =
                backup_manager::recover_qualified_restore_before_open(&profile_lock)?;
            #[cfg(not(target_os = "linux"))]
            let recovered_qualified_restore = false;
            // Claim before the fresh arm, while this child owns the profile lock.
            #[cfg(target_os = "linux")]
            let qualified_recovery = bootstrap.is_some();
            #[cfg(not(target_os = "linux"))]
            let qualified_recovery = false;
            #[cfg(target_os = "linux")]
            let binding = bootstrap
                .map(|bootstrap| bootstrap.attach(profile_lock.previous_armed_session()?))
                .transpose()?;
            let (recovery, armed_playback_session) = if qualified_recovery {
                recovery_mode::classify_boot_marker(profile_lock.arm_session_marker())
            } else {
                (recovery_mode::RecoveryMode::Normal, None)
            };
            #[cfg(target_os = "linux")]
            let (recovery, restart, restore_authorization) = if let Some((mut stream, accepted)) = binding {
                let restore_authorization = recovery_supervisor_linux::Bootstrap::report_armed(
                    &mut stream, armed_playback_session.as_ref().map(backup_manager::ArmedSession::id),
                )?;
                #[cfg(feature = "recovery-package-qualification")]
                {
                    recovery_package_trace::start(&dir, true)?;
                    recovery_package_trace::record("startup_authority", serde_json::json!({
                        "session": armed_playback_session.as_ref().map(backup_manager::ArmedSession::id),
                        "clean_previous": accepted.clean_previous,
                        "intent": accepted.restart,
                    }));
                }
                *setup_witness.lock().map_err(|_| std::io::Error::other("Recovery transport unavailable"))? = Some(stream);
                if accepted.clean_previous && armed_playback_session.as_ref().is_some_and(|marker| {
                    marker.previous == backup_manager::PreviousSession::Unclean
                }) {
                    let restore_authorization = restore_authorization
                        .filter(|_| accepted.restart == Some(StagedRecoveryRestart::Restore));
                    (recovery_mode::RecoveryMode::Normal, accepted.restart, restore_authorization)
                } else {
                    (recovery, None, None)
                }
            } else {
                (recovery, None, None)
            };
            #[cfg(not(target_os = "linux"))]
            let restart: Option<StagedRecoveryRestart> = None;
            let admit_reset = !qualified_recovery || matches!(restart, Some(StagedRecoveryRestart::Reset));
            #[cfg(all(target_os = "linux", feature = "recovery-package-qualification"))]
            let admit_restore = !qualified_recovery || restore_authorization.is_some();
            let automatic_work = recovery.allows_automatic_work();
            #[cfg(all(target_os = "linux", feature = "recovery-package-qualification"))]
            recovery_package_trace::record("journal_begin", serde_json::json!({
                "admit_reset": admit_reset, "admit_restore": admit_restore,
            }));
            #[cfg(target_os = "linux")]
            let applied_qualified_restore = if let Some(authorization) = restore_authorization {
                let session = armed_playback_session.as_ref()
                    .ok_or_else(|| std::io::Error::other("Qualified Restore successor is not armed"))?;
                backup_manager::apply_qualified_restore_before_open(&profile_lock, session.id(), authorization)?
            } else {
                false
            };
            #[cfg(not(target_os = "linux"))]
            let applied_qualified_restore = false;
            let reset_at_startup = factory_reset::prepare_startup_with_admission(
                &dir, backup_manager::pending_restore_exists(&dir).map_err(std::io::Error::other)?, admit_reset,
            ).map_err(std::io::Error::other)?;
            // A browser extension updates independently of the desktop app.
            // Keep already registered standard hosts on this app's protocol;
            // isolated/custom profiles must not replace the normal profile's host.
            startup_mark("browser_host.refresh.begin");
            let browser_host_refresh = if default_profile && automatic_work {
                let resources = resources.clone();
                match std::thread::Builder::new().name("burrata-browser-host-refresh".into())
                    .spawn(move || install_integration::refresh_registered_host(&resources))
                {
                    Ok(task) => Some(task),
                    Err(error) => {
                        log::warn!("Could not start browser helper refresh: {error}");
                        None
                    }
                }
            } else {
                None
            };
            let backup_staging = backup_staging::BackupStaging::open(&dir)?;
            backup_staging.cleanup_abandoned()?;
            let restored_profile = backup_manager::apply_pending_restore_with_admission(
                &dir, &backup_staging, !qualified_recovery,
            ).map_err(std::io::Error::other)?;
            let restored_profile =
                restored_profile || applied_qualified_restore || recovered_qualified_restore;
            #[cfg(all(target_os = "linux", feature = "recovery-package-qualification"))]
            recovery_package_trace::record("journals_opened", serde_json::json!({
                "restored": restored_profile,
                "reset": matches!(&reset_at_startup, factory_reset::Startup::ApplyCredentials { .. }),
            }));
            // Asset protocol grants are process-local. Restored playback can already
            // contain asset:// artwork URLs and skip the HTTPS cache command, so
            // regrant only our own flat artwork cache before the frontend mounts.
            startup_mark("artwork_cache.grants.begin");
            for path in artwork_cache::cached_image_files(&app.path().app_data_dir()?.join("artwork")) {
                app.asset_protocol_scope().allow_file(&path)?;
            }
            startup_mark("artwork_cache.grants.end");
            let yt=tools::bundled_executable("yt-dlp").unwrap_or_else(||tools::executable("system:yt-dlp","yt-dlp"));
            let node=tools::bundled_executable("node").or_else(||Some(tools::executable("system:node","node")));
            let helper=resources.join("youtube-support/bgutil/server/build/main.js");
            let plugin=resources.join("youtube-support/bgutil/plugin");
            let manager=youtube_support::YouTubeSupportManager::new(dir.join("youtube-support"),yt,node,helper.is_file().then_some(helper),plugin.is_dir().then_some(plugin)).with_profile_helper_scratch(&dir);
            youtube_support::initialize_global(manager.clone()).map_err(std::io::Error::other)?;
            tauri::async_runtime::spawn(async move{loop{tokio::time::sleep(std::time::Duration::from_secs(30)).await;let _=manager.stop_helper_if_idle().await;}});

            startup_mark("store.open.begin");
            let store =
                Arc::new(Store::open_observed(&dir.join("burrata.sqlite"), startup_phases::mark).map_err(std::io::Error::other)?);
            if let factory_reset::Startup::ApplyCredentials { quarantine } = reset_at_startup {
                let mut warnings = connections::reset_profile_credentials(&store, default_profile)
                    .map_err(std::io::Error::other)?;
                if default_profile {
                    warnings.extend(managed_provider_session::reset_profile_credentials(&quarantine));
                }
                warnings.extend(subsonic::reset_profile_credentials(&dir, &quarantine));
                subsonic::suppress_automatic_login(&store).map_err(std::io::Error::other)?;
                factory_reset::finish(&dir, warnings).map_err(std::io::Error::other)?;
                #[cfg(all(target_os = "linux", feature = "recovery-package-qualification"))]
                recovery_package_trace::record("reset_finished", serde_json::json!({}));
            }
            startup_mark("store.open.end");
            // The staged database carries the authoritative restore marker.
            // Repair older committed restores before any automatic workers
            // are constructed below.
            let restore_pause_incomplete = [
                restore_work_policy::AutomaticWorkKind::MetadataRetagAnalysis,
                restore_work_policy::AutomaticWorkKind::AssetAutotag,
                restore_work_policy::AutomaticWorkKind::BackgroundSourcePreparation,
            ]
            .into_iter()
            .any(|kind| !restore_work_policy::is_paused(&store, kind));
            if restored_profile && restore_pause_incomplete {
                restore_work_policy::pause_all_after_restore(
                    &store,
                    "startup-recovered-restore",
                )
                .map_err(std::io::Error::other)?;
            }
            let directory_browser = directory_browser::DirectoryBrowser::new(store.clone());
            startup_mark("store.downloads_backfill.begin");
            store.ensure_downloads_collection().map_err(std::io::Error::other)?;
            store.backfill_managed_downloads().map_err(std::io::Error::other)?;
            startup_mark("store.downloads_backfill.end");
            let settings = store.settings().map_err(std::io::Error::other)?;
            playback_diagnostics::set_enabled(settings.playback_diagnostics_enabled);
            let history = Arc::new(playback_history::PlaybackHistory::open_with_barrier(
                &dir.join("playback-history.sqlite"),
                store.library_write_barrier(),
            ).map_err(std::io::Error::other)?);
            let mut diagnostics=Vec::new();
            if qualified_recovery && armed_playback_session.is_none() {
                diagnostics.push(recovery_mode::MARKER_STARTUP_FAILURE.to_owned());
                log::warn!("{}", recovery_mode::MARKER_STARTUP_FAILURE);
            }
            if let Err(error) = backup_manager::finalize_pending_restore(&dir) {
                diagnostics.push(format!("Restore cleanup needs review: {error}"));
            }
            startup_mark("store.recovery.begin");
            match media::recover_download_moves(&store, &settings) {
                Ok(errors) => diagnostics.extend(errors.into_iter().map(|error| format!("Download move needs review: {error}"))),
                Err(error) => diagnostics.push(format!("Download move recovery needs review: {error}")),
            }
            match media::recover_publications(&settings) {
                Ok(recovered)=>for (job_id,asset) in recovered {
                    let commit: Result<()>=(||{
                        store.save_asset(&asset)?;
                        if let Ok(mut job)=store.get_job(&job_id) {
                            job.output_path=Some(asset.path.clone());job.progress=100.0;
                            if job.output_profile=="mp3" && asset.final_codec!="mp3" {
                                job.state="failed".into();job.error=Some("Source publication recovered. Create an MP3 compatibility export from Library.".into());
                            }else{job.state="completed".into();job.error=None;}
                            store.save_job(&job)?;
                        }
                        media::acknowledge_publication(&settings,&job_id)
                    })();
                    if let Err(e)=commit{diagnostics.push(format!("Publication recovery needs review: {e}"));}
                },
                Err(e)=>diagnostics.push(format!("Publication recovery needs review: {e}")),
            }
            match media::recover_retag_journals(&settings) {
                Ok(recovered) => for (id, asset) in recovered {
                    let result: Result<()> = (|| {
                        let previous = store.get_asset_by_id(&asset.id)?.ok_or("Retag recovery asset is missing from the library")?;
                        let payload = serde_json::json!({"bpm":asset.track.bpm,"key":asset.track.key,"bpmAnalysis":asset.track.provenance.get("bpmAnalysis"),"keyAnalysis":asset.track.provenance.get("keyAnalysis")});
                        if asset.track.provenance["retagKind"] == "autotag" {
                            let mut recovered_job=store.list_autotag_records()?.into_iter().find(|row|row["assetId"]==asset.id && row["inputHash"]==previous.hash).map(|row|row["payload"].clone()).unwrap_or_else(||serde_json::json!({"assetId":asset.id,"version":autotag::VERSION,"attempts":0,"nextAttemptAt":null,"message":"Recovered tag write","candidates":[],"chosen":null,"approvedFields":[],"excerptOnly":false}));
                            recovered_job["inputHash"]=serde_json::json!(asset.hash);recovered_job["status"]=serde_json::json!("applied");recovered_job["updatedAt"]=serde_json::json!(chrono::Utc::now().to_rfc3339());
                            store.save_autotagged_asset(&asset, &previous.hash, autotag::VERSION, &recovered_job)?;
                        } else if asset.track.provenance["retagKind"] == "lyrics" {store.save_lyric_asset(&asset,&previous.hash)?;} else { store.save_analyzed_asset(&asset, &previous.hash, analysis::VERSION, &payload)?; }
                        media::acknowledge_retag_journal(&settings, &id)
                    })();
                    if let Err(error) = result { diagnostics.push(format!("Tag recovery needs review: {error}")); }
                },
                Err(error) => diagnostics.push(format!("Tag recovery needs review: {error}")),
            }
            startup_mark("store.recovery.end");
            if !settings.music_directory.is_empty() {
                app.asset_protocol_scope()
                    .allow_directory(PathBuf::from(&settings.music_directory), true)?;
            }
            let asset_scope = app.asset_protocol_scope();
            let asset_grants_started = std::time::Instant::now();
            let mut asset_grant_count = 0usize;
            let mut initial_scope_allowed_count = 0usize;
            let mut classification_pages = 0usize;
            let mut allow_file_calls = 0usize;
            if settings.music_directory.is_empty() {
                // With no recursive music-root grant, keep the original
                // one-pass paged behavior: there is no existing scope to reuse.
                let mut offset = 0usize;
                loop {
                    let paths = store.list_asset_paths_page(500, offset).map_err(std::io::Error::other)?;
                    if paths.is_empty() { break; }
                    let page_len = paths.len();
                    asset_grant_count += page_len;
                    for path in &paths { asset_scope.allow_file(path)?; }
                    allow_file_calls += page_len;
                    offset += page_len;
                    if page_len < 500 { break; }
                }
            } else {
                let music_root = Path::new(&settings.music_directory);
                let mut offset = 0usize;
                let mut needs_explicit_grant = Vec::new();
                // Classify against the unchanged initial scope. Only paths
                // lexically beneath the configured root need exact scope checks;
                // external paths retain the old explicit grant behavior.
                // Retain only grant-required path strings in original order.
                loop {
                    let paths = store.list_asset_paths_page(500, offset).map_err(std::io::Error::other)?;
                    if paths.is_empty() { break; }
                    let page_len = paths.len();
                    asset_grant_count += page_len;
                    let (page_needs_grant, page_already_allowed) =
                        asset_paths_needing_explicit_grants(&asset_scope, paths, Some(music_root));
                    needs_explicit_grant.extend(page_needs_grant);
                    initial_scope_allowed_count += page_already_allowed;
                    classification_pages += 1;
                    offset += page_len;
                    if page_len < 500 { break; }
                }
                allow_file_calls = needs_explicit_grant.len();
                for path in &needs_explicit_grant {
                    asset_scope.allow_file(path)?;
                }
            }
            if startup_trace {
                eprintln!("[startup] phase=asset_protocol_grants count={} classification_pages={} allow_file_calls={} reused_existing={} elapsed_ms={} total_elapsed_ms={}",
                    asset_grant_count, classification_pages, allow_file_calls, initial_scope_allowed_count,
                    asset_grants_started.elapsed().as_millis(), startup_started.elapsed().as_millis());
            }
            let connections = Arc::new(connections::ConnectionManager::new(store.clone()));
            let acquisition =
                Arc::new(AcquisitionManager::new(app.handle().clone(), store.clone(), connections.clone()));
            let artists = Arc::new(artists::ArtistService::new(store.clone()).map_err(std::io::Error::other)?);
            let analysis = Arc::new(analysis::AnalysisManager::new(app.handle().clone(), store.clone()));
            acquisition.set_analysis_manager(analysis.clone());
            let discovery = Arc::new(discovery::DiscoveryService::new(artists.clone(), acquisition.clone(), store.clone(), connections.clone()));
            let autotag = autotag::AutoTagger::new(app.handle().clone(), store.clone(), artists.clone(), connections.clone());
            acquisition.set_autotag_manager(autotag.clone());
            if automatic_work {
                acquisition.start_download_watch_scheduler();
                let recovery_acquisition = acquisition.clone();
            let recovery_settings = settings.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(error) = recovery_acquisition.resume_interrupted_soulseek(recovery_settings).await {
                    eprintln!("Soulseek job recovery failed: {error}");
                }
            });
            }
            let token = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
            let automation = automation::AutomationService::new(app.handle().clone(), store.clone(), acquisition.clone(), artists.clone(), connections.clone(), analysis.clone(), history.clone(), dir.clone());
            automation.set_autotag_manager(autotag.clone());
            let playback = playback::PlaybackService::new_with_recovery(
                app.handle().clone(), store.clone(), acquisition.clone(), history.clone(), recovery, armed_playback_session.as_ref(),
            ).map_err(std::io::Error::other)?;
            let backup_manager = Arc::new(backup_manager::BackupManager::with_playback_and_staging(
                dir.clone(),
                store.clone(),
                history.clone(),
                playback.clone(),
                backup_staging,
            ));
            if automatic_work {
                backup_manager.start_scheduler(app.handle().clone());
            }
            automation.set_playback_service(playback.clone());
            let system_media = match system_media::SystemMediaService::start(app.handle().clone(), playback.clone()) { Ok(service)=>Some(service),Err(error)=>{diagnostics.push(format!("System media controls unavailable: {error}"));None} };
            let local_audio = local_audio::LocalAudioManager::new(store.clone());
            let subsonic = subsonic::Service::new(store.clone(), &dir);
            acquisition.set_subsonic_service(subsonic.clone());
            let jellyfin = subsonic::Service::new_for(store.clone(), &dir, subsonic::Protocol::Jellyfin);
            acquisition.set_jellyfin_service(jellyfin.clone());
            let webview_audio_transport = webview_audio_transport::WebviewAudioTransport::new();
            let webview_audio_transcoder = webview_audio_transcode::WebviewAudioTranscoder::new();
            #[cfg(target_os = "linux")]
            let mpris = match mpris::MprisService::start(app.handle().clone(), automation.clone(), automation.subscribe_playback_state()) {
                Ok(service) => Some(service),
                Err(error) => { diagnostics.push(format!("Desktop media controls unavailable: {error}")); None }
            };
            // Publish the endpoint only after any existing registered host is
            // refreshed, while overlapping its filesystem work with setup.
            startup_mark("browser_host.refresh.join");
            if let Some(task) = browser_host_refresh {
                match task.join() {
                    Ok(Ok(_)) => {}
                    Ok(Err(error)) => log::warn!("Could not refresh the registered browser helper: {error}"),
                    Err(_) => log::warn!("Browser helper refresh worker exited unexpectedly"),
                }
            }
            startup_mark("browser_host.refresh.end");
            let router = automation.router().merge(local_audio.router()).merge(subsonic.router()).merge(jellyfin.router()).merge(webview_audio_transport.router()).merge(webview_audio_transcoder.router());
            startup_mark("browser_bridge.begin");
            let browser = browser_bridge::BrowserBridge::start(app.handle().clone(), store.clone(), dir.clone(), token, router).map_err(std::io::Error::other)?;
            startup_mark("browser_bridge.end");
            let managed_provider_session = managed_provider_session::ManagedProviderSession::new(app.handle().clone(), browser.clone(), dir.clone());
            let playback_resolution = Arc::new(std::sync::Mutex::new(PlaybackResolutionGate::default()));
            let startup_readiness = Arc::new(std::sync::atomic::AtomicBool::new(false));
            if automatic_work {
                let facts_store = store.clone();
                let facts_app = app.handle().clone();
                let readiness = startup_readiness.clone();
                let foreground_playback = playback_resolution.clone();
                let playback_state = playback.clone();
                tauri::async_runtime::spawn(async move {
                    let perf_trace = std::env::var_os("BURRATA_PERF_TRACE").is_some();
                    let worker_started = std::time::Instant::now();
                    // The UI readiness signal starts deferred maintenance. A bounded
                    // fallback keeps headless/API-only launches from starving forever.
                    wait_for_startup_readiness(&readiness).await;
                    let mut playback_updates = playback_state.subscribe();
                    let selection_store = facts_store.clone();
                    let selected = run_after_foreground_idle(
                        &foreground_playback,
                        &mut playback_updates,
                        move || {
                            tokio::task::spawn_blocking(move || {
                                let settings = selection_store.settings()?;
                                let candidates = selection_store.list_quality_facts_candidates(100)?;
                                Ok::<_, String>((settings, candidates))
                            })
                        },
                    )
                    .await
                    .await;
                    let Ok(Ok((settings, assets))) = selected else { return };
                    if perf_trace {
                        eprintln!("[perf] quality_facts.select assets={} elapsed_ms={}", assets.len(), worker_started.elapsed().as_millis());
                    }
                    for (index, asset) in assets.into_iter().enumerate() {
                        // Yield to any active foreground resolution before starting
                        // another disk read. Each blocking job handles one asset only.
                        run_after_foreground_idle(
                            &foreground_playback,
                            &mut playback_updates,
                            || (),
                        )
                        .await;
                        tokio::task::yield_now().await;
                        let item = index + 1;
                        let asset_for_hash = asset.clone();
                        let hash_started = std::time::Instant::now();
                        let hashed = tokio::task::spawn_blocking(move || {
                            let path = Path::new(&asset_for_hash.path);
                            path.is_file()
                                && media::hash_file(path).ok().as_deref() == Some(asset_for_hash.hash.as_str())
                        }).await;
                        let hash_matches = matches!(hashed, Ok(true));
                        if perf_trace {
                            eprintln!("[perf] quality_facts.hash item={} matches={} elapsed_ms={}", item, hash_matches, hash_started.elapsed().as_millis());
                        }
                        if !hash_matches { continue; }
                        let inspect_started = std::time::Instant::now();
                        if let Ok(facts) = media::inspect_quality_facts(Path::new(&asset.path), &settings).await {
                            let save_store = facts_store.clone();
                            let asset_id = asset.id.clone();
                            let expected_hash = asset.hash.clone();
                            let saved = tokio::task::spawn_blocking(move || {
                                save_store.save_asset_quality_facts(&asset_id, &expected_hash, &facts).is_ok()
                            }).await.unwrap_or(false);
                            if saved {
                                let _ = facts_app.emit("asset-facts-updated", &asset.id);
                            }
                            if perf_trace {
                                eprintln!("[perf] quality_facts.inspect item={} saved={} elapsed_ms={}", item, saved, inspect_started.elapsed().as_millis());
                            }
                        } else if perf_trace {
                            eprintln!("[perf] quality_facts.inspect item={} outcome=error elapsed_ms={}", item, inspect_started.elapsed().as_millis());
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    }
                    if perf_trace {
                        eprintln!("[perf] quality_facts.total elapsed_ms={}", worker_started.elapsed().as_millis());
                    }
                });
            }
            let remote_transport: Arc<dyn browser_bridge::ProviderTransport> = managed_provider_session.clone();
            let remote_playlists=Arc::new(remote_playlists::RemotePlaylistService::new(store.clone(),remote_transport));
            { let handle = app.handle().clone(); remote_playlists.set_change_notifier(Arc::new(move || { let _ = handle.emit("automation-library-changed", serde_json::json!({"at":chrono::Utc::now().to_rfc3339()})); })); }
            acquisition.set_remote_playlist_service(remote_playlists.clone());
            discovery.set_remote_service(remote_playlists.clone());
            automation.set_remote_service(remote_playlists.clone());
            startup_mark("automation_endpoint.begin");
            automation.set_base_url(&browser.base_url()).map_err(std::io::Error::other)?;
            startup_mark("automation_endpoint.registered");
            local_audio.set_base_url(browser.base_url());
            subsonic.set_base_url(browser.base_url());
            jellyfin.set_base_url(browser.base_url());
            webview_audio_transport.set_base_url(browser.base_url());
            webview_audio_transcoder.set_base_url(browser.base_url());
            let playlist_watcher = Arc::new(std::sync::Mutex::new(StartupPlaylistWatcher::default()));
            // Opening the app must not enqueue a bulk file-retag pass. Current
            // playback analysis uses resource-bound caches; explicit tagging
            // and newly acquired-file processing keep their separate actions.
            let startup_diagnostics = Arc::new(std::sync::Mutex::new(diagnostics));
            if automatic_work {
                let store = store.clone();
                let automation = automation.clone();
                let readiness = startup_readiness.clone();
                let diagnostics = startup_diagnostics.clone();
                let app = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
                    while !readiness.load(std::sync::atomic::Ordering::Acquire)
                        && tokio::time::Instant::now() < deadline
                    {
                        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    }
                    let recovery = tokio::task::spawn_blocking(move || media::organize::recover_current(&store, &automation)).await;
                    let issues = match recovery {
                        Ok(Ok(issues)) => issues,
                        Ok(Err(error)) => vec![error],
                        Err(error) => vec![error.to_string()],
                    };
                    if let Ok(mut diagnostics) = diagnostics.lock() {
                        diagnostics.extend(issues.into_iter().map(|issue| format!("Download organize recovery: {issue}")));
                    }
                    let _ = app.emit("asset-facts-updated", "");
                    let _ = app.emit("sort-availability-updated", ());
                });
            }

            if automatic_work {
                let app = app.handle().clone();
                let store = store.clone();
                let history = history.clone();
                let readiness = startup_readiness.clone();
                let watcher_state = playlist_watcher.clone();
                let diagnostics = startup_diagnostics.clone();
                tauri::async_runtime::spawn(async move {
                    wait_for_startup_readiness(&readiness).await;
                    let _ = tokio::task::spawn_blocking(move || {
                        if watcher_state.lock().map_or(true, |state| state.stopping) {
                            return;
                        }
                        match playlist_watch::PlaylistWatcher::start(app, store, history) {
                            Ok(watcher) => {
                                if let Ok(mut state) = watcher_state.lock() {
                                    if !state.stopping {
                                        state.watcher = Some(watcher);
                                    }
                                }
                            }
                            Err(error) => {
                                if let Ok(mut diagnostics) = diagnostics.lock() {
                                    diagnostics.push(error);
                                }
                            }
                        }
                    }).await;
                });
            }
            let sort_availability_backfill = Arc::new(SortAvailabilityBackfill::new(
                store.clone(),
                playback.clone(),
                playback_resolution.clone(),
                app.handle().clone(),
                startup_readiness.clone(),
            ));
            // Fill library search text for listings saved before it existed; the
            // worker yields to playback startup and stops once nothing is stale.
            if automatic_work {
                sort_availability_backfill.request();
                // Rebuild the artist/album projection in the background once it has
                // been stale for a few seconds (pages keep serving the previous one),
                // at most every 20 s during bulk changes, and never during playback start.
                storage::library::SERVE_PREVIOUS_ENTITIES.store(true, std::sync::atomic::Ordering::Relaxed);
                // The rebuild reads every saved track for seconds; run it on its own
                // connection (WAL lets the app's connection keep reading meanwhile)
                // so it never holds the shared store lock that every command waits on.
                let rebuild_database = dir.join("burrata.sqlite");
                let store = store.clone();
                let playback = playback.clone();
                let app_handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    let mut stale_ticks = 0u32;
                    let mut last_rebuild: Option<std::time::Instant> = None;
                    let mut rebuild_store: Option<Arc<Store>> = None;
                    // Leave startup I/O alone; the previous projection is served meanwhile.
                    tokio::time::sleep(std::time::Duration::from_secs(15)).await;
                    loop {
                        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                        let starting = {
                            let updates = playback.subscribe();
                            let snapshot = updates.borrow();
                            let status = snapshot["status"].as_str().unwrap_or_default();
                            status == "resolving"
                                || (status == "buffering" && snapshot["diagnostics"]["firstAudioMs"].is_null())
                        };
                        let dirty = {
                            let store = store.clone();
                            tokio::task::spawn_blocking(move || store.library_entities_dirty())
                                .await
                                .ok()
                                .and_then(|result| result.ok())
                                .unwrap_or(false)
                        };
                        stale_ticks = if dirty { stale_ticks + 1 } else { 0 };
                        let spaced = last_rebuild.is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(20));
                        if stale_ticks < 2 || starting || !spaced {
                            continue;
                        }
                        if rebuild_store.is_none() {
                            let path = rebuild_database.clone();
                            rebuild_store = tokio::task::spawn_blocking(move || Store::open(&path).map(Arc::new))
                                .await
                                .ok()
                                .and_then(|opened| opened.ok());
                        }
                        let Some(worker_store) = rebuild_store.clone() else { continue };
                        let rebuilt = tokio::task::spawn_blocking(move || worker_store.refresh_library_entities_if_dirty()).await;
                        last_rebuild = Some(std::time::Instant::now());
                        stale_ticks = 0;
                        if matches!(rebuilt, Ok(Ok(true))) {
                            let _ = app_handle.emit("library-entities-refreshed", ());
                        }
                    }
                });
            }
            startup_mark("background_workers.started");
            if startup_trace {
                // Diagnostic only: report how long the main thread takes to run a no-op
                // during the first seconds, which exposes anything blocking IPC dispatch.
                let probe_app = app.handle().clone();
                std::thread::spawn(move || {
                    for _ in 0..60 {
                        std::thread::sleep(std::time::Duration::from_millis(250));
                        let sent = std::time::Instant::now();
                        let (done_tx, done_rx) = std::sync::mpsc::channel();
                        if probe_app.run_on_main_thread(move || { let _ = done_tx.send(()); }).is_err() { return; }
                        let _ = done_rx.recv_timeout(std::time::Duration::from_secs(30));
                        let lag = sent.elapsed().as_millis();
                        if lag > 100 {
                            eprintln!("[startup] main_thread_lag_ms={lag} at_ms={}", startup_started.elapsed().as_millis());
                        }
                    }
                });
            }
            let playback_provider_session_status = std::sync::Mutex::new(managed_provider_session.status());
            if automatic_work {
                // The saved-source scan reads a library page under the store lock
                // (~1 s on large debug profiles). Running it here blocked setup on
                // the main thread, delaying every startup IPC; run it after the
                // first library page instead, on the blocking pool.
                let acquisition = acquisition.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                    let _ = tokio::task::spawn_blocking(move || source_preparation::schedule_saved(acquisition)).await;
                });
            }
            // Throttled, pausable; waits well after startup before its first lookup.
            if automatic_work {
                playlist_enrichment::start(acquisition.clone());
            }
            app.manage(AppState { discovery, autotag, store, organize_download_jobs: Arc::default(), _profile_lock: profile_lock, _armed_playback_session: armed_playback_session, #[cfg(target_os = "linux")] qualified_recovery, #[cfg(target_os = "linux")] staged_recovery_restart: std::sync::Mutex::new(None), profile_dir: dir, factory_reset_freeze: Arc::default(), backup_manager, import_drops, directory_browser, automation, playback, _system_media: system_media, #[cfg(target_os = "linux")] _mpris: mpris, local_audio, subsonic, jellyfin, webview_audio_transport, webview_audio_transcoder, acquisition, diagnostics: startup_diagnostics, browser, managed_provider_session, playback_provider_session_status, remote_playlists, preview_warmup_cancel:std::sync::Mutex::new(None), playback_resolution, startup_readiness, webview_identification: webview_identification::WebViewIdentification::default(), connections, artists, analysis, analysis_selection_jobs: analysis_selection::AnalysisSelectionJobs::new(), stream_analysis_selection_jobs: analysis_stream_selection::SelectedStreamAnalysisJobs::new(), loudness_analysis_jobs: Arc::default(), waveform_analysis_jobs: Arc::default(), history, playlist_watcher, provider_reads: Arc::new(provider_read_requests::ProviderReadRequests::default()), sort_availability_backfill, backup_frontend_preference_session_id });
            #[cfg(all(target_os = "linux", feature = "recovery-package-qualification"))]
            if qualified_recovery {
                recovery_package_trace::start_actor(app.handle().clone(), app.state::<AppState>().profile_dir.clone());
            }
            startup_mark("setup.end");
            Ok(())
        })
        .invoke_handler({
            let handler: Box<dyn Fn(tauri::ipc::Invoke) -> bool + Send + Sync> = Box::new(tauri::generate_handler![
            export_backup_settings,
            preview_backup_restore,
            submit_backup_checkpoint,
            inspect_backup_settings,
            apply_backup_settings,
            list_track_files,list_track_info_files,locate_missing_track_file,remove_missing_track_file_record,set_preferred_track_file,set_remote_playlist_write_sync_enabled,remote_playlist_connection_status,connect_remote_playlist_provider,disconnect_remote_playlist_provider,list_remote_playlists,browse_remote_playlist,browse_youtube_channel_videos,browse_remote_artist,browse_remote_artist_tracks,browse_remote_album_tracks,browse_spotify_track,prepare_spotify_recording_crosswalk,search_remote_playlists,cancel_remote_read,repair_spotify_durations_public,cancel_public_spotify_duration_repair,public_spotify_duration_repair_running,list_remote_playlist_bindings,import_remote_playlists,get_remote_playlist_import_job,cancel_remote_playlist_import,refresh_remote_playlist_binding,get_remote_playlist_sync_preview,search_remote_playlist_writeback_candidates,apply_remote_playlist_sync_preview,get_managed_provider_session_status,start_managed_provider_login,start_managed_provider_background,stop_managed_provider_session,confirm_managed_provider_account,create_verification_playlist,create_youtube_handoff_pairing_code,
            inspect_backup, consume_import_drop, create_backup, estimate_backup, get_backup_job, get_active_backup_job, cancel_backup_job, restore_backup, get_restore_work_policy, review_restored_automatic_work, choose_backup_restore_root, get_backup_schedule, set_backup_schedule, choose_backup_schedule_destination, get_backup_frontend_preferences, ack_backup_frontend_preferences, get_backup_playback_restore, ack_backup_playback_restore,
            get_release_setup, complete_release_setup, check_library_files, pick_directory, preview_relocate_assets, relocate_assets, undo_relocate_assets, get_relocate_assets_undo, repair_soulseek_metadata, get_radio_recognition, set_radio_recognition, choose_music_directory,
            migrate_native_playback, get_playback_snapshot, playback_command,
            play_recovered_occurrence,
            offer_durable_checkpoint_token, submit_durable_checkpoint,
            get_browser_install_status, register_browser_host, unregister_browser_host,
            get_subsonic_status, connect_subsonic, disconnect_subsonic, set_subsonic_preferences,
            browse_subsonic, get_subsonic_track_artwork, refresh_subsonic, seed_subsonic,
            get_jellyfin_status, connect_jellyfin, disconnect_jellyfin, refresh_jellyfin, set_jellyfin_preferences, browse_jellyfin, get_jellyfin_track_artwork,
            youtube_support_status,youtube_support_check,youtube_support_update,youtube_support_rollback,youtube_support_diagnose,
            get_radio_stations, rename_radio_station,  resolve_radio_station_artwork, resolve_radio_station_artwork_large, take_launch_spotify_link, get_station_details, poll_radio_station, identify_radio_station, get_mpv_status, open_in_mpv,
            search_radio_stations, add_radio_station, add_custom_radio_station, edit_radio_station_url, get_radio_playlist_option, set_radio_playlist_option, list_radio_playlist_targets, remove_radio_station,
            get_radio_metadata,
            get_sidebar_layout,
            save_sidebar_layout,
            list_search_sources, register_chapter_track, search_source, catalog_artist_crosswalk, catalog_artist_corroborate, get_artist_overrides, set_artist_override, catalog_artist_suggestions, catalog_search_identity_links, catalog_search_release_links, catalog_search_verified_playback_links, poll_search_source, inspect_youtube_source, enrich_search_result, get_autotag_jobs, get_autotag_settings, save_autotag_settings, retry_autotag, repair_download_source_tags, review_autotag_candidate, apply_autotag_review, apply_recognition_review,
            get_browser_status, get_automation_status, set_automation_permissions, automation_playback_state, automation_playback_complete, automation_queued_playback_accept, automation_queued_playback_update, automation_queued_playback_status, automation_identify_complete, set_automation_frontend_ready, automation_layout_complete, automation_search_ui_complete, automation_search_controls_complete, automation_player_panel_complete, automation_ui_navigation_complete,
            request_browser_import,
            import_collection_url,
            preview_collection_import,
            apply_collection_import,
            retry_import_failures,
            enrich_import_track,
            set_import_playback_mode,
            list_browser_imports,
            load_browser_import,
            import_browser_snapshot,
            list_genres,
            get_chart,
            list_snapshots,
            load_snapshot,
            get_chart_memberships,
            get_track_details,
            cancel_playback_resolution,
            list_tracks,
            list_favorite_track_ids,
            list_tracks_page,check_downloads_page, remove_missing_downloads,
            list_local_album_matches, set_local_album_match, get_library_entity, get_library_track_membership, get_playlist_artwork, list_library_entities, list_library_albums_for_track, list_library_entity_tracks, save_library_artist, save_library_album, remove_library_entity_save,
            list_track_prefix,
            get_tracks,
            identify_playing_track,
            cancel_playing_track_identification,
            get_playing_track_detections,
            get_saved_track_detections,
            list_track_bookmarks,
            ownership::local_ownership,
            ownership::filter_owned_for_download,
            create_track_bookmark,
            update_track_bookmark,
            delete_track_bookmark,
            list_all_track_bookmarks,
            set_playing_track_detection_enabled,
            detect_playing_track_segment,
            set_favorite,
            set_disposition,
            update_track,
            preview_unsorted_library_entries,
            remove_unsorted_library_entries,
            list_collections,
            list_deleted_collections,
            delete_collection,
            restore_collection,
            create_collection,
            rename_collection,
            remove_from_collection,
            add_to_collection,
            append_playlist_entries,
            import_tracks, preview_import_tracks, pick_import_audio_sources, preview_local_audio_import,
        merge_recordings,
            search_tracks,
            search_audio_tracks,
            save_audio_match,
            find_candidates,
            find_soulseek_album_candidates,
            browse_soulseek_directory,
            prepare_download_match_identity,
            find_download_candidates,
            resolve_candidate_audio,
            warm_track_previews,
            warm_playback_candidate_search,
            choose_play_anyway_source,
            get_playlist_enrichment_status,
            set_playlist_enrichment_enabled,
            clear_user_chosen_playback_source,
            prepare_search_result_sources,
            prepare_upcoming_playback_source,
            inspect_candidate,
            assess_download_candidate,
            enqueue_download,
            list_download_watches,
            queue_download_watch,
            control_download_watch,
            cancel_download,
            retry_download,
            list_jobs,
            get_settings,
            get_live_bpm,
            get_live_playback_estimates,
            get_playback_waveform,
            get_cached_stream_analysis,
            get_playback_diagnostics_status,
            set_playback_diagnostics_enabled,
            clear_playback_diagnostics,
            get_current_track_lyrics, get_current_youtube_transcript, search_current_track_lyric_candidates, select_current_track_lyric_candidate, save_current_track_lyrics_to_file, export_current_track_lyrics_text,
            export_playback_diagnostics,

            get_diagnostics,
            save_settings, reset_application_settings, factory_reset, get_factory_reset_status, ack_factory_reset,
            check_dependencies,
            list_assets,
            preview_download_reorganization,
            apply_download_reorganization,
            media::organize::preview_organize_downloads,
            media::organize::start_organize_downloads,
            media::organize::get_organize_downloads,
            media::organize::cancel_organize_downloads,
            legacy_chapter_playlist::redownload_legacy_chapters,
            get_asset_by_id,
            list_assets_for_paths,
            list_assets_by_ids,
            list_artist_local_assets_page,
            match_artist_playback_sources,
            list_asset_artist_matches_page,
            list_track_files_for_recordings,
            count_assets,
            get_analysis_status_for_assets,
            get_loudness_settings, set_loudness_settings, get_loudness_decision_for_asset,
            set_loudness_album_context,
            start_loudness_analysis, get_loudness_analysis_status, cancel_loudness_analysis,
            start_local_waveform_analysis, get_local_waveform_analysis_status,
            cancel_local_waveform_analysis, get_local_waveform_analysis,
            read_analysis_cache_record, write_analysis_cache_record,
            import_local_file, apply_local_audio_import,
            export_mp3,
            export_playlist, export_mixxx_playlist, resume_playlist_mirror, copy_playlist, move_playlist_entry,
            get_playlist_hierarchy, save_playlist_hierarchy, place_imported_playlist_items, preview_portable_playlist_export,
            render_portable_playlist_export, export_portable_playlist, preview_portable_playlist_import,
            apply_portable_playlist_import, resolve_portable_playback_candidate, preview_playlist_mirror_migration, migrate_playlist_mirror_v1,
            preview_history_playlist_export, render_history_playlist_export, get_history_mirror_options, set_history_mirror_options, preview_restored_playlist_sync, resume_reviewed_restored_playlist_sync, resume_history_playlist_mirror,
            get_playlist_mirror_options, set_playlist_mirror_options,
            open_in_file_manager,
            open_external_url
            ,get_connections, save_connections, test_connections, get_managed_slskd_download_settings, save_managed_slskd_download_settings, get_slskd_shares, rescan_slskd_shares, add_managed_slskd_share, remove_managed_slskd_share, translate_current_track_lyrics, lookup_media_context,
            start_slskd_search, get_slskd_search, cancel_slskd_search,
            search_artists, search_albums, resolve_track_album, get_cached_track_album, remember_track_album_choice, verify_spotify_album_membership, get_artist_artwork, get_lastfm_top_track_artwork, cached_spotify_artist_ref, resolve_bandcamp_artist_alias, get_artist_profile, get_artist_releases, get_artist_discography, get_release_editions, get_release_tracks, save_library_tracks,
            get_artist_tracks, get_artist_top_tracks, set_now_playing_fullscreen, get_artist_collaborations, get_musicbrainz_recording_credits, resolve_classical_work_composer, resolve_recording_metadata,
            list_directory_browser_roots, list_directory_browser_children, choose_directory_browser_root, add_directory_browser_root, remove_directory_browser_root, browse_directory_browser, start_directory_browser_sort_availability, get_directory_browser_sort_availability, cancel_directory_browser_sort_availability, start_directory_browser_scan, get_directory_browser_scan, cancel_directory_browser_scan,
            import_onetagger_discogs, list_local_playlists, import_local_playlist,
            analyze_local_assets, get_analysis_status, start_selected_asset_analysis, get_selected_asset_analysis, cancel_selected_asset_analysis, apply_selected_asset_analysis, start_selected_stream_analysis, start_stream_media_analysis, get_cached_stream_media_analysis, get_selected_stream_analysis, cancel_selected_stream_analysis, apply_selected_stream_analysis, scan_local_playlists, sync_playlists, playlist_watcher_running,
            get_radio_song_track,set_playlist_shortcut_binding,get_playlist_preferences,set_playlist_shortcut,set_favorites_playlist,set_favorite_membership,get_radio_history_setting,set_radio_history_setting,record_radio_history,
            record_playback, list_playback_history, search_playback_history, get_track_library_summary, clear_playback_history, inspect_chapters,
            enrich_chapters, cache_artwork, cache_asset_artwork, artwork_display::read_cached_artwork_display, get_song_radio
            ]);
            // Diagnostic only: synchronous commands run inside this call on the
            // main thread, so a slow one here is UI-freezing work to move off it.
            let trace = std::env::var("BURRATA_STARTUP_TRACE").is_ok_and(|value| value == "1");
            move |invoke: tauri::ipc::Invoke| {
                let trace_start = trace.then(|| {
                    (invoke.message.command().to_owned(), std::time::Instant::now())
                });
                let handled = handler(invoke);
                if handled {
                    startup_phases::mark_ipc_served();
                }
                if let Some((command, started)) = trace_start {
                    let elapsed = started.elapsed().as_millis();
                    if elapsed >= 50 {
                        eprintln!("[startup] main_thread_command command={command} elapsed_ms={elapsed}");
                    }
                }
                handled
            }
        })
        .build(context)
        .expect("Cannot start Burrata")
        .run({
            #[cfg(target_os = "linux")]
            let handler = held_recovery_exit_handler(witness_stream);
            #[cfg(not(target_os = "linux"))]
            let handler = held_recovery_exit_handler();
            handler
        });
}

#[cfg(target_os = "linux")]
pub(crate) use recovery_witness_linux::RestartIntent as StagedRecoveryRestart;

#[cfg(not(target_os = "linux"))]
#[derive(Clone, Copy)]
pub(crate) enum StagedRecoveryRestart {
    Restore,
    Reset,
}

pub(crate) fn request_staged_recovery_restart(
    app: &tauri::AppHandle,
    intent: StagedRecoveryRestart,
) -> bool {
    #[cfg(target_os = "linux")]
    if let Some(state) = app.try_state::<AppState>() {
        if state.qualified_recovery {
            let mut staged = state
                .staged_recovery_restart
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if staged.is_none() {
                *staged = Some(intent);
                #[cfg(feature = "recovery-package-qualification")]
                recovery_package_trace::staged_intent(&state.profile_dir, intent);
            }
            drop(staged);
            app.exit(0);
            return true;
        }
    }
    let _ = (app, intent);
    false
}

fn held_recovery_exit_handler(
    #[cfg(target_os = "linux")] witness: Arc<
        std::sync::Mutex<Option<std::os::unix::net::UnixStream>>,
    >,
) -> impl FnMut(&tauri::AppHandle, tauri::RunEvent) {
    use graceful_exit::{ExitFailure, ExitRequest, ExitRequestGate, ExitWork};

    let gate = Arc::new(std::sync::Mutex::new(ExitRequestGate::default()));
    move |app, event| match event {
        tauri::RunEvent::ExitRequested { code, api, .. } => {
            // Tauri runs setup after constructing this event handler.
            #[cfg(target_os = "linux")]
            let supervised = app
                .try_state::<AppState>()
                .is_some_and(|state| state.qualified_recovery);
            #[cfg(not(target_os = "linux"))]
            let supervised = false;
            if !supervised {
                return;
            }
            if code == Some(tauri::RESTART_EXIT_CODE) {
                api.prevent_exit();
                return;
            }
            #[cfg(target_os = "linux")]
            let requested_ns = recovery_witness_linux::monotonic_ns();
            let state = app.state::<AppState>();
            #[cfg(target_os = "linux")]
            let adopted_restore = if code == Some(0) {
                match state.backup_manager.take_qualified_restore() {
                    Ok(Some(mut restore)) => match restore.adopt() {
                        Ok(attempt) => Some((attempt, restore)),
                        Err(_) => {
                            state.backup_manager.abandon_qualified_restore(app, restore);
                            api.prevent_exit();
                            return;
                        }
                    },
                    Ok(None) => None,
                    Err(_) => {
                        api.prevent_exit();
                        return;
                    }
                }
            } else {
                None
            };
            let request = gate
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .request(code);
            if request == ExitRequest::Allow {
                return;
            }
            api.prevent_exit();
            if request == ExitRequest::Wait {
                return;
            }
            #[cfg(target_os = "linux")]
            let (attempt, qualified_restore) = match adopted_restore {
                Some((attempt, restore)) => (Ok(attempt), Some(restore)),
                None => (state.playback.begin_native_ingress_drain(), None),
            };
            #[cfg(target_os = "linux")]
            let mut witness = {
                let witness = witness
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .take()
                    .map(|stream| {
                        let marker = state
                            ._armed_playback_session
                            .as_ref()
                            .ok_or(ExitFailure::Marker)?;
                        let requested_ns = requested_ns.map_err(|_| ExitFailure::Marker)?;
                        let request = recovery_witness_linux::ExitRequestFrame::first_at(
                            marker.id(),
                            requested_ns,
                        )
                        .with_restart(if code == Some(0) {
                            state
                                .staged_recovery_restart
                                .lock()
                                .unwrap_or_else(|error| error.into_inner())
                                .take()
                        } else {
                            None
                        });
                        let request = match qualified_restore.as_ref() {
                            Some(restore) => request.with_restore(restore.anchor()),
                            None => request,
                        };
                        Ok::<_, ExitFailure>((request, stream))
                    })
                    .transpose();
                witness
            };
            #[cfg(not(target_os = "linux"))]
            let attempt = state.playback.begin_native_ingress_drain();
            let app = app.clone();
            let gate = gate.clone();
            tauri::async_runtime::spawn_blocking(move || {
                let worker_app = app.clone();
                #[cfg(all(target_os = "linux", feature = "recovery-package-qualification"))]
                let restore_progress =
                    Arc::new(crate::recovery_package_trace::RestoreWorkProgress::new());
                #[cfg(all(target_os = "linux", feature = "recovery-package-qualification"))]
                let worker_progress = restore_progress.clone();
                let outcome = attempt.and_then(|mut attempt| {
                    #[cfg(target_os = "linux")]
                    if let Some((request, stream)) =
                        witness.as_mut().map_err(|_| ExitFailure::Marker)?
                    {
                        request
                            .bind(stream, &mut attempt)
                            .map_err(|_| ExitFailure::Marker)?;
                    }

                    #[cfg(all(target_os = "linux", feature = "recovery-package-qualification"))]
                    restore_progress.enter(crate::recovery_package_trace::RestoreWorkStage::Drain);
                    #[cfg(target_os = "linux")]
                    let prepare_request = witness
                        .as_ref()
                        .ok()
                        .and_then(|binding| binding.as_ref())
                        .map(|(request, _)| *request);
                    #[cfg(target_os = "linux")]
                    let restore_proof = Arc::new(std::sync::Mutex::new(None));
                    #[cfg(target_os = "linux")]
                    let worker_proof = restore_proof.clone();
                    attempt.coordinate(
                        |drained| {
                            let (send, receive) = std::sync::mpsc::channel();
                            tauri::async_runtime::spawn_blocking(move || {
                                let session = drained.session();
                                let witness_attempt = drained.witness_attempt();
                                #[cfg(target_os = "linux")]
                                let deadline = drained.deadline();
                                let state = worker_app.state::<AppState>();
                                #[cfg(target_os = "linux")]
                                let (checkpoint_committed, proof) =
                                    match recovery_supervisor_linux::exit_fault() {
                                        Ok(recovery_supervisor_linux::ExitFault::None) => {
                                            match qualified_restore {
                                                Some(restore) => match prepare_request {
                                                    Some(request) => state
                                                        .backup_manager
                                                        .finish_qualified_restore(
                                                            restore, drained, request,
                                                            #[cfg(feature = "recovery-package-qualification")]
                                                            &worker_progress,
                                                        )
                                                        .map_or((false, None), |proof| {
                                                            (true, Some(proof))
                                                        }),
                                                    None => (false, None),
                                                },
                                                None => (
                                                    state
                                                        .playback
                                                        .final_checkpoint_after_drain(drained)
                                                        .is_ok(),
                                                    None,
                                                ),
                                            }
                                        }
                                        Ok(recovery_supervisor_linux::ExitFault::WithholdWork) => {
                                            // Keep the result channel alive past the shared cutoff.
                                            std::thread::sleep(graceful_exit::EXIT_BUDGET);
                                            return;
                                        }
                                        Ok(recovery_supervisor_linux::ExitFault::FinalWrite)
                                        | Err(_) => (false, None),
                                    };
                                #[cfg(not(target_os = "linux"))]
                                let checkpoint_committed =
                                    state.playback.final_checkpoint_after_drain(drained).is_ok();
                                #[cfg(all(target_os = "linux", feature = "recovery-package-qualification"))]
                                if checkpoint_committed {
                                    worker_progress.enter(crate::recovery_package_trace::RestoreWorkStage::HelperShutdown);
                                }
                                let shutdown_complete = shutdown_playback_helpers(&state);
                                #[cfg(target_os = "linux")]
                                let prepared_digest = prepare_request
                                    .filter(|_| checkpoint_committed && shutdown_complete)
                                    .and_then(|request| {
                                        #[cfg(feature = "recovery-package-qualification")]
                                        worker_progress.enter(crate::recovery_package_trace::RestoreWorkStage::PreparedMarker);
                                        request
                                            .prepare_with_restore(
                                                &state.profile_dir,
                                                deadline,
                                                proof,
                                            )
                                            .ok()
                                    });
                                #[cfg(target_os = "linux")]
                                if let Ok(mut slot) = worker_proof.lock() {
                                    *slot = proof;
                                }
                                #[cfg(not(target_os = "linux"))]
                                let prepared_digest = None;
                                let _ = send.send(ExitWork {
                                    session,
                                    witness_attempt,
                                    checkpoint_committed,
                                    shutdown_complete,
                                    prepared_digest,
                                });
                            });
                            Ok(receive)
                        },
                        |_, deadline, prepared_digest| {
                            #[cfg(target_os = "linux")]
                            if let (Ok(Some((request, stream))), Some(digest)) =
                                (witness.as_mut(), prepared_digest)
                            {
                                let proof = restore_proof
                                    .lock()
                                    .map_err(|_| ExitFailure::Marker)?
                                    .take();
                                #[cfg(feature = "recovery-package-qualification")]
                                restore_progress.enter(crate::recovery_package_trace::RestoreWorkStage::WorkReport);
                                return request
                                    .report_completed_work_with_restore(
                                        stream, digest, deadline, proof,
                                    )
                                    .map_err(|_| ExitFailure::Marker);
                            }
                            let _ = (deadline, prepared_digest);
                            Err(ExitFailure::Marker)
                        },
                    )
                });
                if let Err(error) = &outcome {
                    #[cfg(all(target_os = "linux", feature = "recovery-package-qualification"))]
                    if let Ok(Some((request, _))) = &witness {
                        request.record_restore_work_failure(restore_progress.label());
                    }
                    log::warn!("Recovery exit barrier did not certify clean shutdown: {error:?}");
                }
                let code = code.unwrap_or(0);
                #[cfg(target_os = "linux")]
                let code = if supervised && outcome.is_err() && code == 0 {
                    1
                } else {
                    code
                };
                gate.lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .ready(code);
                app.exit(code);
            });
        }
        tauri::RunEvent::Exit => {
            let state = app.state::<AppState>();
            if !matches!(
                *gate.lock().unwrap_or_else(|error| error.into_inner()),
                ExitRequestGate::Released
            ) {
                state.playback.flush_checkpoint_for_exit();
                shutdown_playback_helpers(&state);
            }
        }
        _ => {}
    }
}

fn shutdown_playback_helpers(state: &AppState) -> bool {
    state.sort_availability_backfill.stop();
    let native = tauri::async_runtime::block_on(state.playback.shutdown_identification_for_exit());
    if let Err(error) = &native {
        eprintln!("Recognition shutdown: {error}");
    }
    let webview = tauri::async_runtime::block_on(state.webview_identification.shutdown_for_exit());
    if let Err(error) = &webview {
        eprintln!("WebView recognition shutdown: {error}");
    }
    state.managed_provider_session.shutdown();
    let watcher = state.playlist_watcher.lock().map(|mut state| {
        state.stopping = true;
        state.watcher.take()
    });
    let watcher_complete = watcher.is_ok();
    drop(watcher);
    state.browser.shutdown();
    let youtube_complete = youtube_support::global()
        .is_none_or(|manager| tauri::async_runtime::block_on(manager.shutdown_for_exit()).is_ok());
    native.is_ok() && webview.is_ok() && watcher_complete && youtube_complete
}

#[cfg(test)]
mod webview_media_event_trace_flag_tests {
    use super::webview_media_event_trace_enabled;

    #[test]
    fn event_trace_requires_exact_opt_in_value() {
        assert!(webview_media_event_trace_enabled(Some("1")));
        for value in [
            None,
            Some(""),
            Some("0"),
            Some("true"),
            Some(" 1"),
            Some("1 "),
        ] {
            assert!(!webview_media_event_trace_enabled(value));
        }
    }
}

#[cfg(test)]
mod asset_protocol_startup_grant_tests {
    use super::asset_paths_needing_explicit_grants;
    use tauri::Manager;

    #[test]
    fn initial_scope_classification_preserves_exact_tauri_permission_behavior() {
        let app = tauri::test::mock_app();
        let scope = app.asset_protocol_scope();
        let root = tempfile::tempdir().unwrap();
        let in_root = root.path().join("inside.flac");
        let hidden = root.path().join(".hidden.flac");
        std::fs::write(&in_root, b"fixture").unwrap();
        std::fs::write(&hidden, b"fixture").unwrap();
        let external_dir = tempfile::tempdir().unwrap();
        let external = external_dir.path().join("outside.flac");
        std::fs::write(&external, b"fixture").unwrap();
        let missing = external_dir.path().join("later.flac");
        let missing_in_root = root.path().join("later-inside.flac");

        scope.allow_directory(root.path(), true).unwrap();
        // Recursive directory access permits a not-yet-created child path.
        assert!(scope.is_allowed(&missing_in_root));
        std::fs::write(&missing_in_root, b"fixture").unwrap();
        assert!(scope.is_allowed(&missing_in_root));
        let (pending, already_allowed) = asset_paths_needing_explicit_grants(
            &scope,
            vec![
                in_root.to_string_lossy().into_owned(),
                external.to_string_lossy().into_owned(),
                external.to_string_lossy().into_owned(),
                hidden.to_string_lossy().into_owned(),
                missing.to_string_lossy().into_owned(),
            ],
            Some(root.path()),
        );
        // Tauri excludes leading-dot paths by default on Unix, but a leading
        // dot is an ordinary filename on Windows. Preserve each platform's
        // actual scope policy rather than imposing the Unix fixture outcome.
        let hidden_initially_allowed = cfg!(windows);
        assert_eq!(already_allowed, 1 + usize::from(hidden_initially_allowed));
        let mut expected_pending = vec![
            external.to_string_lossy().into_owned(),
            external.to_string_lossy().into_owned(),
        ];
        if !hidden_initially_allowed {
            expected_pending.push(hidden.to_string_lossy().into_owned());
        }
        expected_pending.push(missing.to_string_lossy().into_owned());
        assert_eq!(pending, expected_pending);
        assert!(scope.is_allowed(&in_root));
        assert!(!scope.is_allowed(&external));
        assert_eq!(scope.is_allowed(&hidden), hidden_initially_allowed);
        assert!(!scope.is_allowed(&missing));

        // Explicit grants retain the previous behavior for every initially
        // denied path; no directory pattern is added by this optimization.
        for path in &pending {
            scope.allow_file(path).unwrap();
        }
        assert!(scope.is_allowed(&external));
        assert!(scope.is_allowed(&hidden));
        // Tauri preserves the exact path pattern before the file exists.
        assert!(scope.is_allowed(&missing));
        std::fs::write(&missing, b"fixture").unwrap();
        assert!(scope.is_allowed(&missing));
        assert!(!scope.is_allowed(external_dir.path().join("unrelated.flac")));

        let forbidden = external_dir.path().join("forbidden.flac");
        std::fs::write(&forbidden, b"fixture").unwrap();
        scope.forbid_file(&forbidden).unwrap();
        let (pending, already_allowed) = asset_paths_needing_explicit_grants(
            &scope,
            vec![forbidden.to_string_lossy().into_owned()],
            Some(root.path()),
        );
        assert_eq!(already_allowed, 0);
        assert_eq!(pending, vec![forbidden.to_string_lossy().into_owned()]);
        scope.allow_file(&forbidden).unwrap();
        assert!(!scope.is_allowed(&forbidden));

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let broken = root.path().join("broken-link.flac");
            symlink(external_dir.path().join("not-created.flac"), &broken).unwrap();
            let (pending, already_allowed) = asset_paths_needing_explicit_grants(
                &scope,
                vec![broken.to_string_lossy().into_owned()],
                Some(root.path()),
            );
            assert_eq!(already_allowed, 0);
            assert_eq!(pending, vec![broken.to_string_lossy().into_owned()]);
            scope.allow_file(&broken).unwrap();
            assert!(!scope.is_allowed(&broken));
        }
    }

    #[test]
    fn no_music_root_keeps_every_asset_on_explicit_grant_path() {
        let app = tauri::test::mock_app();
        let scope = app.asset_protocol_scope();
        let root = tempfile::tempdir().unwrap();
        let existing = root.path().join("inside.flac");
        std::fs::write(&existing, b"fixture").unwrap();
        scope.allow_directory(root.path(), true).unwrap();

        // The caller's no-root branch avoids classification entirely; this
        // helper result documents that no root means no reusable grant.
        let (pending, already_allowed) = asset_paths_needing_explicit_grants(
            &scope,
            vec![existing.to_string_lossy().into_owned()],
            None,
        );
        assert_eq!(already_allowed, 0);
        assert_eq!(pending, vec![existing.to_string_lossy().into_owned()]);
    }
}

#[cfg(test)]
#[test]
fn webview_header_policy_never_exposes_names_values_or_urls() {
    let value = webview_header_policy(&[
        ("Authorization".into(), "Bearer private".into()),
        ("x-private-name".into(), "https://private.example".into()),
    ]);
    assert_eq!(value["authorization"], true);
    assert_eq!(value["other"], true);
    assert_eq!(value["headerCount"], 2);
    assert!(!value.to_string().contains("private"));
    assert!(!value.to_string().contains("Bearer"));
}

#[cfg(test)]
mod playback_candidate_prefetch_tests {
    use super::*;
    #[test]
    fn foreground_cancels_only_legacy_browse_warmup_not_independent_queue_work() {
        let (warm_stop, warm_cancel) = tokio::sync::watch::channel(false);
        let (queue_stop, queue_cancel) = tokio::sync::watch::channel(false);
        let slot = std::sync::Mutex::new(Some(warm_stop));
        cancel_preview_warmup(&slot);
        assert!(*warm_cancel.borrow());
        assert!(!*queue_cancel.borrow());
        assert!(slot.lock().unwrap().is_none());
        cancel_preview_warmup(&slot);
        queue_stop.send_replace(true);
        assert!(*queue_cancel.borrow());
    }

    #[test]
    fn upcoming_trace_opt_in_is_exact_and_payload_is_redacted() {
        assert!(playback_trace_is_enabled(Some("1")));
        for value in [None, Some("0"), Some("true"), Some("")] {
            assert!(!playback_trace_is_enabled(value));
        }
        let payload = upcoming_candidate_search_trace_payload(
            "upcoming_candidate_search_end",
            "9c7d5b83-b3a5-46ca-b3da-d5be420d8472",
            "youtube",
            24,
            serde_json::json!({"requestId":"9c7d5b83-b3a5-46ca-b3da-d5be420d8472","ok":true,"resultCount":3,"cancelled":false,"deadline":false}),
        );
        assert_eq!(payload["provider"], "youtube");
        assert_eq!(payload["details"]["resultCount"], 3);
        for forbidden in ["title", "query", "url", "candidateId", "cacheKey"] {
            assert!(payload.get(forbidden).is_none());
            assert!(payload["details"].get(forbidden).is_none());
        }
        assert!(!payload.to_string().contains("Magalenha"));
        assert!(!payload.to_string().contains("qySa2Xtq0kU"));
    }

    #[test]
    fn native_and_direct_local_radio_paths_do_not_start_speculative_search() {
        let track = Track {
            provider: "spotify".into(),
            ..Track::default()
        };
        assert!(playback_candidate_search_needed(false, &track));
        assert!(!playback_candidate_search_needed(true, &track));
        let local = Track {
            local_path: Some("/music/a.flac".into()),
            ..track.clone()
        };
        assert!(!playback_candidate_search_needed(false, &local));
        for provider in ["youtube", "soundcloud"] {
            let direct = Track {
                provider: provider.into(),
                ..track.clone()
            };
            assert!(!playback_candidate_search_needed(false, &direct));
        }
        let radio = Track {
            provider: "radio".into(),
            ..track
        };
        assert!(!playback_candidate_search_needed(false, &radio));
    }
    #[tokio::test]
    async fn settings_elapsed_time_and_early_cancellation_do_not_restart_prefetch_budget() {
        let deadline = playback_sources::PlaybackDeadline::after(std::time::Duration::from_secs(8));
        assert!(check_playback_candidate_search_budget(false, deadline).is_ok());
        assert!(check_playback_candidate_search_budget(true, deadline).is_err());
        let expired = playback_sources::PlaybackDeadline::at(
            tokio::time::Instant::now() - std::time::Duration::from_millis(1),
        );
        assert!(check_playback_candidate_search_budget(false, expired).is_err());
        assert!(check_playback_candidate_search_budget(false, expired)
            .unwrap_err()
            .contains("deadline"));
    }
}

#[cfg(test)]
mod managed_playback_session_invalidation_tests {
    use super::*;
    fn healthy() -> managed_provider_session::ManagedProviderSessionStatus {
        managed_provider_session::ManagedProviderSessionStatus {
            enabled: true,
            native_login_available: true,
            running: true,
            mode: "native-ready".into(),
            spotify_account_id: Some("spotify-a".into()),
            youtube_account_id: Some("youtube-a".into()),
            pending_youtube_account_id: None,
            pending_youtube_display_name: None,
            account_revisions: [("spotify".into(), 1), ("youtube".into(), 1)]
                .into_iter()
                .collect(),
            connection_seen: true,
            message: String::new(),
            transport: String::new(),
            credential_storage: "keyring".into(),
            youtube_login_page: None,
            youtube_reconnect_required: false,
        }
    }
    #[test]
    fn healthy_poll_and_idle_transport_do_not_invalidate_sources() {
        let previous = healthy();
        let mut current = previous.clone();
        assert!(changed_managed_playback_providers(&previous, &current).is_empty());
        current.running = false;
        current.connection_seen = false;
        current.mode = "idle".into();
        current.message = "Transport is idle".into();
        assert!(changed_managed_playback_providers(&previous, &current).is_empty());
    }
    #[test]
    fn switch_revision_expiry_and_stop_invalidate_only_affected_accounts() {
        let previous = healthy();
        let mut current = previous.clone();
        current.youtube_account_id = Some("youtube-b".into());
        assert_eq!(
            changed_managed_playback_providers(&previous, &current),
            ["youtube"]
        );
        current = previous.clone();
        current.account_revisions.insert("spotify".into(), 2);
        assert_eq!(
            changed_managed_playback_providers(&previous, &current),
            ["spotify"]
        );
        current = previous.clone();
        current.youtube_reconnect_required = true;
        assert_eq!(
            changed_managed_playback_providers(&previous, &current),
            ["youtube"]
        );
        current = previous.clone();
        current.mode = "stopped".into();
        assert_eq!(
            changed_managed_playback_providers(&previous, &current),
            ["spotify", "youtube"]
        );
        assert_eq!(
            changed_managed_playback_providers(&current, &previous),
            ["spotify", "youtube"]
        );
    }
    #[test]
    fn account_session_fence_cancels_old_resolution_and_preserves_next_generation() {
        let mut gate = PlaybackResolutionGate::default();
        let (_, cancelled) = gate.begin(12).unwrap();
        assert_eq!(gate.cancel_for_provider_session_change(), 13);
        assert!(*cancelled.borrow());
        assert!(!gate.has_current_resolution());
        for _ in 0..5 {
            assert_eq!(gate.cancel_for_provider_session_change(), 13);
        }
        assert_eq!(gate.generation, 12);
        assert!(gate.begin(13).is_ok());
    }
}

#[cfg(test)]
mod playback_request_budget_tests {
    use super::*;

    #[test]
    fn youtube_aac_duration_requires_same_fresh_extractor_source() {
        let candidate = Candidate {
            provider: "youtube".into(),
            id: "youtube:Vrk3cibQD1k".into(),
            duration_seconds: Some(999.0),
            ..Candidate::default()
        };
        let quality = serde_json::json!({"resolvedProviderId":"Vrk3cibQD1k", "extractedDurationSeconds":263.0, "mimeType":"audio/mp4", "codec":"mp4a.40.2", "formatHasVideo":false});
        assert_eq!(
            youtube_aac_extractor_duration(Some(&candidate), &quality),
            Some(263.0)
        );
        for (key, value) in [
            ("resolvedProviderId", serde_json::json!("other")),
            ("extractedDurationSeconds", serde_json::Value::Null),
            ("mimeType", serde_json::json!("audio/webm")),
            ("codec", serde_json::json!("opus")),
            ("formatHasVideo", serde_json::json!(true)),
        ] {
            let mut altered = quality.clone();
            altered[key] = value;
            assert_eq!(
                youtube_aac_extractor_duration(Some(&candidate), &altered),
                None,
                "{key}"
            );
        }
        assert_eq!(youtube_aac_extractor_duration(None, &quality), None);
    }
    #[test]
    fn omitted_legacy_setting_keeps_twenty_second_startup_budget() {
        let mut legacy = serde_json::to_value(Settings::default()).unwrap();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("playbackStartupTimeoutSeconds");
        let settings: Settings = serde_json::from_value(legacy).unwrap();
        assert_eq!(
            playback_request_budget(&settings, None),
            std::time::Duration::from_secs(20)
        );
    }
    #[test]
    fn configured_budget_accepts_remaining_time_and_rejects_client_extensions() {
        for seconds in [20, 30, 45] {
            let settings = Settings {
                playback_startup_timeout_seconds: seconds,
                ..Settings::default()
            };
            assert_eq!(
                playback_request_budget(&settings, None),
                std::time::Duration::from_secs(seconds.into())
            );
            assert_eq!(
                playback_request_budget(&settings, Some(12_345)),
                std::time::Duration::from_millis(12_345)
            );
            assert_eq!(
                playback_request_budget(&settings, Some(0)),
                std::time::Duration::from_millis(1)
            );
            for requested in [60_000, u64::MAX] {
                assert_eq!(
                    playback_request_budget(&settings, Some(requested)),
                    std::time::Duration::from_secs(seconds.into())
                );
            }
        }
    }
    #[test]
    fn invalid_persisted_budget_falls_back_to_bounded_legacy_default() {
        let settings = Settings {
            playback_startup_timeout_seconds: u32::MAX,
            ..Settings::default()
        };
        assert_eq!(
            playback_request_budget(&settings, Some(u64::MAX)),
            std::time::Duration::from_secs(20)
        );
    }
}

#[cfg(test)]
mod seek_recovery_relay_tests {
    use super::*;

    fn fixture() -> (Track, Candidate, String) {
        let source = "https://rr1.googlevideo.com/videoplayback?sig=private".to_owned();
        let track = Track {
            id: "youtube:abcdefghijk".into(),
            provider: "youtube".into(),
            provider_id: "abcdefghijk".into(),
            source_url: "https://www.youtube.com/watch?v=abcdefghijk".into(),
            title: "Exact video".into(),
            duration_seconds: Some(300.0),
            ..Track::default()
        };
        let candidate = Candidate {
            id: track.id.clone(),
            provider: "youtube".into(),
            url: track.source_url.clone(),
            title: track.title.clone(),
            duration_seconds: track.duration_seconds,
            ..Candidate::default()
        };
        (track, candidate, source)
    }

    #[test]
    fn only_relays_the_exact_remote_youtube_source_during_seek_recovery() {
        let (track, candidate, source) = fixture();
        assert!(should_relay_seek_recovery_source(
            true,
            &track,
            Some(&candidate),
            &source,
            false,
            false,
        ));
        assert!(!should_relay_seek_recovery_source(
            false,
            &track,
            Some(&candidate),
            &source,
            false,
            false,
        ));
        assert!(!should_relay_seek_recovery_source(
            true,
            &track,
            Some(&candidate),
            &source,
            true,
            false,
        ));
        assert!(!should_relay_seek_recovery_source(
            true,
            &track,
            Some(&candidate),
            &source,
            false,
            true,
        ));
        assert!(!should_relay_seek_recovery_source(
            true,
            &track,
            Some(&candidate),
            "https://unrelated.example/audio.mp4",
            false,
            false,
        ));
        let mut wrong_video = candidate;
        wrong_video.id = "youtube:other-video".into();
        assert!(!should_relay_seek_recovery_source(
            true,
            &track,
            Some(&wrong_video),
            &source,
            false,
            false,
        ));
    }
}

#[cfg(test)]
mod candidate_audio_deadline_tests {
    use super::*;
    #[tokio::test]
    async fn spent_budget_rejects_even_immediately_ready_audio_without_resetting_deadline() {
        let deadline = playback_sources::PlaybackDeadline::after(std::time::Duration::ZERO);
        let (stop, observer) = tokio::sync::watch::channel(false);
        let result =
            resolve_with_candidate_audio_deadline(deadline, &stop, async { Ok("audio") }).await;
        assert!(result
            .unwrap_err()
            .contains("remaining playback startup budget"));
        assert!(*observer.borrow());
    }
    #[tokio::test]
    async fn timed_out_subscriber_leaves_independent_caller_cancellation_unchanged() {
        let deadline = playback_sources::PlaybackDeadline::after(std::time::Duration::ZERO);
        let (stop, observer) = tokio::sync::watch::channel(false);
        let (_other_stop, other_observer) = tokio::sync::watch::channel(false);
        let result = resolve_with_candidate_audio_deadline(
            deadline,
            &stop,
            std::future::pending::<Result<()>>(),
        )
        .await;
        assert!(result
            .unwrap_err()
            .contains("remaining playback startup budget"));
        assert!(*observer.borrow());
        assert!(!*other_observer.borrow());
    }
    #[tokio::test]
    async fn ready_audio_with_remaining_budget_does_not_cancel_its_registration() {
        let deadline = playback_sources::PlaybackDeadline::after(std::time::Duration::from_secs(1));
        let (stop, observer) = tokio::sync::watch::channel(false);
        assert_eq!(
            resolve_with_candidate_audio_deadline(deadline, &stop, async { Ok("audio") })
                .await
                .unwrap(),
            "audio"
        );
        assert!(!*observer.borrow());
    }
}
