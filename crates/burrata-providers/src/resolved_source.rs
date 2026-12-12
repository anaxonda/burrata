//! Plain data produced by playback source resolution; shared by the resolver
//! (in the app) and by provider fallbacks that build resolved sources.

use crate::{models::Candidate, radio::RadioStation};
use burrata_core::audio_source::AudioSource;
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolvedSourceOrigin {
    Existing,
    /// An opaque audio lease issued by the registered desktop provider.
    MediaServer,
    /// Anonymous experimental player response; chapter information is unknown.
    DirectYoutube,
}
impl ResolvedSourceOrigin {
    pub fn permits_automatic_chapter_inspection(self) -> bool {
        self != Self::DirectYoutube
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

/// A media-server fallback is usable only when its alternate recording is an
/// exact, accepted, non-metadata-only match.
pub fn verified_alternate(source: &ResolvedSource) -> bool {
    use crate::recording_match::{
        Comparison, MatchAction, MatchAssessment, MatchRelationship, ProofStrength,
    };
    let Some(metadata) = source
        .candidate
        .as_ref()
        .and_then(|candidate| candidate.source_metadata.as_ref())
    else {
        return false;
    };
    let Ok(assessment) =
        serde_json::from_value::<MatchAssessment>(metadata["matching"]["assessment"].clone())
    else {
        return false;
    };
    assessment.relationship == MatchRelationship::Exact
        && assessment.action == MatchAction::Accept
        && assessment.proof_strength != ProofStrength::MetadataOnly
        && assessment.dimensions.title == Comparison::Agree
        && assessment.dimensions.artists == Comparison::Agree
        && assessment.dimensions.version == Comparison::Agree
        && assessment.dimensions.runtime == Comparison::Agree
        && assessment.dimensions.guests != Comparison::Conflict
        && assessment.dimensions.work != Comparison::Conflict
}

/// The YouTube Music fallback runs the ordinary search at the Exact matching
/// level, so the resolver has already accepted the candidate under the normal
/// rules. Unlike a media-server alternate, extractor metadata (title, artist,
/// runtime agree; an Exact relationship; no version/guest/work conflict) is
/// sufficient: official audio uploads rarely carry an independent identifier.
pub fn verified_catalog_fallback(source: &ResolvedSource) -> bool {
    use crate::recording_match::{Comparison, MatchAction, MatchAssessment, MatchRelationship};
    let Some(metadata) = source
        .candidate
        .as_ref()
        .and_then(|candidate| candidate.source_metadata.as_ref())
    else {
        return false;
    };
    let Ok(assessment) =
        serde_json::from_value::<MatchAssessment>(metadata["matching"]["assessment"].clone())
    else {
        return false;
    };
    assessment.relationship == MatchRelationship::Exact
        && assessment.action == MatchAction::Accept
        && assessment.dimensions.title == Comparison::Agree
        && assessment.dimensions.artists == Comparison::Agree
        && assessment.dimensions.runtime == Comparison::Agree
        && assessment.dimensions.version != Comparison::Conflict
        && assessment.dimensions.guests != Comparison::Conflict
        && assessment.dimensions.work != Comparison::Conflict
}
