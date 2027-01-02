//! Tauri-free persistence layer for Burrata. Depends only on `burrata-core`.

#[cfg(all(target_os = "android", debug_assertions))]
pub mod android_sync_io;
pub mod change_feed;
pub mod hooks;
pub mod inspect;
pub mod playlist_incremental;
pub mod reader_versions;
pub mod spotify_mb_crosswalk;
pub mod sqlite_tmp;
pub mod startup_phases;
pub mod storage;
pub mod track_sort_sql;
pub mod track_sort_text;
