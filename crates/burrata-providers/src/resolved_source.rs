//! Plain data produced by playback source resolution; shared by the resolver
//! (in the app) and by provider fallbacks that build resolved sources.

use crate::{models::Candidate, radio::RadioStation};
use burrata_core::audio_source::AudioSource;
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolvedSourceOrigin {
    Existing,
    /// Anonymous experimental player response; chapter information is unknown.
    DirectYoutube,
}
impl ResolvedSourceOrigin {
    pub fn permits_automatic_chapter_inspection(self) -> bool {
        self == Self::Existing
    }
}

#[derive(Clone)]
pub struct ResolvedSource {
    pub origin: ResolvedSourceOrigin,
    pub source: AudioSource,
    pub candidate: Option<Candidate>,
    pub quality: Value,
    pub station: Option<RadioStation>,
    pub duration: Option<f64>,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FailedPlaybackCandidate {
    pub provider: String,
    pub id: String,
}
