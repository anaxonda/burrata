use serde::{Deserialize, Serialize};

pub use burrata_core::models::{
    is_placeholder_chapter_title, ArtistLinkingPreset, ArtistLinkingSettings, AudioFacts,
    AudioFormat, Candidate, CandidateSource, Chapter, Chart, ChartMembership, Collection,
    Dependency, DownloadJob, DownloadLayout, DownloadPlaylistContext, DownloadRequest,
    EffectiveArtistLinkingRules, Genre, LocalAsset, PlaybackRange, Preview, ReplacementDisposition,
    Settings, SoulseekProgress, Track,
};

#[cfg(test)]
mod core_model_identity_tests {
    #[test]
    fn app_facade_has_core_type_identity() {
        let _: burrata_core::models::Track = super::Track::default();
        let _: burrata_core::models::Candidate = super::Candidate::default();
    }
}
