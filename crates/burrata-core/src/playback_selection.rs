//! Pure playback-selection predicates over a track.

use crate::{
    analysis_model::AnalysisResource,
    models::{Settings, Track},
};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// The source the user themselves chose for one saved recording. It proves nothing about the
/// recording, but its measurements may be saved because the user said "this one".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserSourceChoice {
    pub source_id: Option<String>,
    pub url: String,
}

impl UserSourceChoice {
    /// A remembered "Play anyway".
    pub fn from_saved(value: &Value) -> Option<Self> {
        (value["schemaVersion"] == 1
            && value["userChosen"] == true
            && value["provider"] == "youtube")
            .then_some(())?;
        Some(Self {
            source_id: Some(value["candidateId"].as_str()?.to_owned()),
            url: value["url"].as_str()?.to_owned(),
        })
    }

    /// The page the track is pinned to. Links that came with an import or a search do not count.
    pub fn from_track(track: &Track) -> Option<Self> {
        let provenance = &track.provenance;
        let pinned = provenance["playbackMode"] == "source"
            && !automatic_browser_source_mode(track)
            || provenance["userSelectedSource"] == true
            || provenance["explicitSourceLock"] == true;
        let url = track.source_url.trim();
        (pinned && track.playback_range.is_none() && !url.is_empty()).then(|| Self {
            source_id: None,
            url: url.to_owned(),
        })
    }

    /// Ties the choice to the source that was measured for it, so that neither can change
    /// between the measurement and saving it.
    pub fn fingerprint(&self, resource: &AnalysisResource) -> Option<String> {
        let AnalysisResource::Stream {
            provider,
            source_identity_sha256,
            playback_only: false,
            ..
        } = resource
        else {
            return None;
        };
        let bytes = serde_json::to_vec(&(
            "user-source-choice-v1",
            provider,
            source_identity_sha256,
            &self.source_id,
            &self.url,
        ))
        .ok()?;
        Some(format!("{:x}", Sha256::digest(bytes)))
    }
}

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
            "radio" | "local" | "upload" | "slsk" | "slskd" | "relisten" | "archive78"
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
