use serde::{Deserialize, Serialize};

pub use burrata_core::models::{
    is_placeholder_chapter_title, ArtistLinkingPreset, ArtistLinkingSettings, AudioFacts,
    AudioFormat, Candidate, CandidateSource, Chapter, Collection, DownloadJob, DownloadLayout,
    DownloadPlaylistContext, DownloadRequest, EffectiveArtistLinkingRules, LocalAsset,
    PlaybackRange, ReplacementDisposition, Settings, SoulseekProgress, Track,
};

#[cfg(test)]
mod core_model_identity_tests {
    #[test]
    fn app_facade_has_core_type_identity() {
        let _: burrata_core::models::Track = super::Track::default();
        let _: burrata_core::models::Candidate = super::Candidate::default();
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Genre {
    pub id: String,
    pub name: String,
    pub chart_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chart {
    pub id: String,
    pub provider: String,
    pub title: String,
    pub source_url: String,
    pub fetched_at: String,
    pub tracks: Vec<Track>,
    pub stale: bool,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChartMembership {
    pub provider: String,
    pub title: String,
    pub source_url: String,
    pub rank: Option<u32>,
    pub fetched_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub kind: String,
    pub url: String,
    pub can_seek: bool,
    pub can_volume: bool,
    pub can_autoplay: bool,
    pub is_excerpt: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Dependency {
    pub name: String,
    pub available: bool,
    pub version: Option<String>,
    pub message: String,
}
