//! Tauri-free provider clients for Burrata. Depends on `burrata-core` and
//! `burrata-store`, never on the app, Tauri or axum.

pub mod diagnostic_metrics;
pub mod env;
pub mod tools;

pub use env::ProviderEnv;
pub mod google_lyrics;
pub mod jellyfin_client;
pub mod lidarr_metadata;
pub mod subsonic_cache;
pub mod subsonic_client;
pub mod subsonic_login;
