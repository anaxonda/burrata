//! Core matcher exports plus the observer-instrumented assessment wrappers.

use burrata_core::match_observation::{with_match_observer, MatchObserver, MatchPhase};

use crate::diagnostic_metrics::MatchObserverAdapter;
use burrata_core::models::{Candidate, Track};

/// Stateless adapter over the process-wide diagnostic metrics; the one
/// observer implementation, shared by the app through `recording_match`.
const MATCH_OBSERVER: MatchObserverAdapter = MatchObserverAdapter;

fn observe(phase: MatchPhase, action: &mut dyn FnMut()) {
    MATCH_OBSERVER.observe(phase, action);
}

pub use burrata_core::recording_match::{
    alternative_rank, candidate_has_version_marker, candidate_is_official_or_verified_artist,
    classical_release_confirmed, classical_release_decides, native_catalog_annotation_source,
    request_has_version_marker, runtime_close, same_retrieval_title, search_plausibility_penalty,
    semantic_version, soundcloud_purchase_release_id, verified_soulseek_folder_artist,
    youtube_presenter_inspection_hint, youtube_title_performer_inspection_hint, EVALUATOR_VERSION,
};
pub use burrata_core::recording_match::{
    compare_prepared, AlternativeKind, ComparedEvidence, Comparison, FlexibleMatchingOptions,
    MatchAction, MatchAssessment, MatchDimensions, MatchLevel, MatchPolicy, MatchReason,
    MatchRelationship, MatchStage, PreparedMatchInput, ProofStrength,
    RecordingScopedCreditVariantEvidence, RecordingScopedIsrcAuthority,
    RecordingScopedIsrcMembershipEvidence, RecordingScopedRuntimeVariantEvidence,
    RecordingScopedTitleAliasEvidence, ScopedArtistCreditSetAliasEvidence,
    ScopedArtistNameAliasEvidence,
};

pub fn prepare(track: &Track, candidate: &Candidate) -> PreparedMatchInput {
    with_match_observer(observe, || {
        burrata_core::recording_match::prepare(track, candidate)
    })
}

pub fn assess_prepared(
    input: &PreparedMatchInput,
    level: MatchLevel,
    stage: MatchStage,
) -> MatchAssessment {
    with_match_observer(observe, || {
        burrata_core::recording_match::assess_prepared(input, level, stage)
    })
}

pub fn assess_prepared_with_options(
    input: &PreparedMatchInput,
    level: MatchLevel,
    stage: MatchStage,
    options: &FlexibleMatchingOptions,
) -> MatchAssessment {
    with_match_observer(observe, || {
        burrata_core::recording_match::assess_prepared_with_options(input, level, stage, options)
    })
}

pub fn assess(
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
) -> MatchAssessment {
    with_match_observer(observe, || {
        burrata_core::recording_match::assess(track, candidate, level, stage)
    })
}

pub fn assess_with_options(
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    options: &FlexibleMatchingOptions,
) -> MatchAssessment {
    with_match_observer(observe, || {
        burrata_core::recording_match::assess_with_options(track, candidate, level, stage, options)
    })
}

pub fn assess_with_primary_credit_override(
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    primary_credit_override: &[String],
) -> MatchAssessment {
    with_match_observer(observe, || {
        burrata_core::recording_match::assess_with_primary_credit_override(
            track,
            candidate,
            level,
            stage,
            primary_credit_override,
        )
    })
}

pub fn assess_with_primary_credit_override_and_options(
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    primary_credit_override: &[String],
    options: &FlexibleMatchingOptions,
) -> MatchAssessment {
    with_match_observer(observe, || {
        burrata_core::recording_match::assess_with_primary_credit_override_and_options(
            track,
            candidate,
            level,
            stage,
            primary_credit_override,
            options,
        )
    })
}

pub fn assess_with_lexical_credit_override_and_options(
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    lexical_credit_names: &[String],
    options: &FlexibleMatchingOptions,
) -> MatchAssessment {
    with_match_observer(observe, || {
        burrata_core::recording_match::assess_with_lexical_credit_override_and_options(
            track,
            candidate,
            level,
            stage,
            lexical_credit_names,
            options,
        )
    })
}

pub fn assess_with_scoped_occurrence_title_and_credit(
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    primary_credit_override: &[String],
) -> MatchAssessment {
    with_match_observer(observe, || {
        burrata_core::recording_match::assess_with_scoped_occurrence_title_and_credit(
            track,
            candidate,
            level,
            stage,
            primary_credit_override,
        )
    })
}

pub fn assess_with_scoped_occurrence_title_and_credit_and_options(
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    primary_credit_override: &[String],
    options: &FlexibleMatchingOptions,
) -> MatchAssessment {
    with_match_observer(observe, || {
        burrata_core::recording_match::assess_with_scoped_occurrence_title_and_credit_and_options(
            track,
            candidate,
            level,
            stage,
            primary_credit_override,
            options,
        )
    })
}

pub fn assess_with_scoped_artist_name_alias(
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    requested_name: &str,
    candidate_name: &str,
) -> MatchAssessment {
    with_match_observer(observe, || {
        burrata_core::recording_match::assess_with_scoped_artist_name_alias(
            track,
            candidate,
            level,
            stage,
            requested_name,
            candidate_name,
        )
    })
}

pub fn assess_with_scoped_artist_name_alias_and_options(
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    requested_name: &str,
    candidate_name: &str,
    options: &FlexibleMatchingOptions,
) -> MatchAssessment {
    with_match_observer(observe, || {
        burrata_core::recording_match::assess_with_scoped_artist_name_alias_and_options(
            track,
            candidate,
            level,
            stage,
            requested_name,
            candidate_name,
            options,
        )
    })
}

pub fn assess_with_scoped_artist_credit_set_variant(
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    variant: &burrata_core::recording_identity::VerifiedArtistCreditSetVariant,
) -> MatchAssessment {
    with_match_observer(observe, || {
        burrata_core::recording_match::assess_with_scoped_artist_credit_set_variant(
            track, candidate, level, stage, variant,
        )
    })
}

pub fn assess_with_scoped_artist_credit_set_variant_and_options(
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    variant: &burrata_core::recording_identity::VerifiedArtistCreditSetVariant,
    options: &FlexibleMatchingOptions,
) -> MatchAssessment {
    with_match_observer(observe, || {
        burrata_core::recording_match::assess_with_scoped_artist_credit_set_variant_and_options(
            track, candidate, level, stage, variant, options,
        )
    })
}
