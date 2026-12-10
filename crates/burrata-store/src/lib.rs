//! Tauri-free persistence layer for Burrata. Depends only on `burrata-core`.

pub mod change_feed;
pub mod hooks;
pub mod playlist_incremental;
pub mod reader_versions;
pub mod spotify_mb_crosswalk;
pub mod startup_phases;
pub mod storage;
pub mod track_sort_sql;
pub mod track_sort_text;
