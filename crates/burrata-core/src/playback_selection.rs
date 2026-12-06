//! Pure playback-selection predicates over a track.

use crate::models::{Settings, Track};

fn valid_youtube_video_id(value: &str) -> bool {
    value.len() == 11
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

pub fn automatic_browser_source_mode(track: &Track) -> bool {
    track.provenance["browserImport"].as_bool() == Some(true)
        && track.provenance["captureProvider"].as_str() == Some("youtube")
        && track.provenance["playbackMode"].as_str() == Some("source")
        && track.provenance["manualFields"]["playbackMode"].as_bool() != Some(true)
}

pub fn exact_youtube_music_selection(track: &Track) -> bool {
    let id = &track.provider_id;
    track.provider == "youtube"
        && track.provenance["catalogProvider"] == "youtube-music"
        && valid_youtube_video_id(id)
        && track.id == format!("youtube:{id}")
        && track.source_url == format!("https://www.youtube.com/watch?v={id}")
}

pub fn source_resolution_is_pinned(
    track: &Track,
    selected: bool,
    _settings: &Settings,
    local_path_pins: bool,
) -> bool {
    let playback_mode = track.provenance["playbackMode"].as_str();
    selected
        || (local_path_pins && track.local_path.is_some())
        || matches!(
            track.provider.as_str(),
            "radio" | "local" | "upload" | "slsk" | "slskd"
        )
        || track.playback_range.is_some()
        || (playback_mode == Some("source") && !automatic_browser_source_mode(track))
        || track.provenance["userSelectedSource"].as_bool() == Some(true)
        || track.provenance["explicitSourceLock"].as_bool() == Some(true)
        || matches!(
            track.provenance["sourceKind"].as_str(),
            Some("youtubeRadio" | "upload" | "uploaded" | "localUpload")
        )
}
