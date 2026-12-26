//! Tauri-free matching and policy primitives.

pub mod album_membership;
pub mod analysis_model;
pub mod api_version;
pub mod artist_credit;
pub mod artist_ref;
pub mod audio_format_rank;
pub mod audio_quality;
pub mod audio_source;
pub mod background_work_policy;
pub mod bandcamp_url;
pub mod browser_import;
pub mod catalog_artist_proof;
pub mod chart_changes;
pub mod classical_movement_title;
pub mod credit_roles;
pub mod dj_target_root;
pub mod download_organize;
pub mod event_sink;
pub mod file_identity;
pub mod import_evidence;
pub mod imports;
pub mod legacy_discogs_credit;
pub mod library_copy;
pub mod local_source;
pub mod match_observation;
pub mod match_policy;
pub mod matching;
pub mod metadata_normalization;
pub mod models;
pub mod ownership_types;
pub mod play_count;
pub mod playback_failure;
pub mod playback_policy;
pub mod playback_selection;
pub mod playlist_enrichment;
pub mod playlist_hierarchy;
pub mod playlist_sync_status;
pub mod portable_playlist;
pub mod profile_name_evidence;
pub mod public_url;
pub mod radio_types;
pub mod recording_filename;
pub mod recording_identity;
pub mod recording_match;
pub mod recording_match_aliases;
pub mod release_date;
pub mod relocate_log;
pub mod rt;
pub mod safe_copy;
pub mod search_plan;
pub mod source_url;
pub mod spotify_catalog_identity;
pub mod spotify_role_context;
pub mod text_fold;
pub mod track_fingerprint;
pub mod track_sort_text;
pub mod youtube_display_artist;
pub mod youtube_recording_metadata;
pub mod youtube_title_parse;
pub mod ytdlp_health;
pub mod ytdlp_update_state;

#[cfg(test)]
mod recording_match_corpus;

#[cfg(test)]
mod match_observer_test_input;
