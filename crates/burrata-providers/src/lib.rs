//! Tauri-free provider clients for Burrata. Depends on `burrata-core` and
//! `burrata-store`, never on the app, Tauri or axum.

pub mod browser_snapshot;
pub mod diagnostic_metrics;
pub mod env;
pub mod tools;

pub use env::ProviderEnv;
pub mod google_lyrics;
pub mod import_metadata;
pub mod isrc_crosswalk;
pub mod jellyfin_client;
pub mod lidarr_metadata;
pub mod monochrome_resolver;
pub mod net_safety;
pub mod playback_util;
pub mod provider_read_requests;
pub mod providers;
pub mod recording_match;
pub mod spotify_auth_cache;
pub mod spotify_auth_refresh_process;
pub mod subsonic_cache;
pub mod subsonic_client;
pub mod subsonic_login;
pub mod youtube_download_recovery;
pub mod youtube_web_search;
