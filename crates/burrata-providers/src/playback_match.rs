//! Playback orchestration for the shared policy evaluator. Transport verification
//! stays here; provider-specific matching decisions belong to recording_match.
#[path = "playback_caption.rs"]
mod caption;
use super::*;
use crate::recording_match::{
    self, Comparison, MatchAction, MatchAssessment, MatchLevel, MatchRelationship, MatchStage,
    ProofStrength,
};
pub(super) use caption::secondary_title_only;
pub(crate) use caption::{album_extraction_matches, dated_album_caption};
use std::collections::HashSet;
pub const VERSION: &str = crate::recording_match::EVALUATOR_VERSION;

#[derive(Debug, Clone)]
pub struct SharedGateDiagnostic {
    pub action: MatchAction,
    pub relationship: MatchRelationship,
    pub reasons: Vec<crate::recording_match::MatchReason>,
    pub dimensions: crate::recording_match::MatchDimensions,
}

pub fn fingerprint(identity: &str, level: MatchLevel) -> String {
    format!(
        "{:x}",
        Sha256::digest(format!("recording-match:{VERSION}:{level:?}:{identity}").as_bytes())
    )
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SharedEvidenceRank {
    pub relationship: MatchRelationship,
    pub action: MatchAction,
    pub proof_strength: ProofStrength,
    pub ambiguity_count: u16,
    pub alternative_category: u8,
}

impl SharedEvidenceRank {
    fn from_assessment(assessment: &MatchAssessment) -> Self {
        let evidence = assessment.evidence.as_ref();
        let dimensions = evidence
            .map(|evidence| &evidence.dimensions)
            .unwrap_or(&assessment.dimensions);
        let unknown_dimensions = [
            dimensions.title,
            dimensions.artists,
            dimensions.guests,
            dimensions.version,
            dimensions.runtime,
            dimensions.isrc,
            dimensions.work,
        ]
        .into_iter()
        .filter(|dimension| *dimension == Comparison::Unknown)
        .count() as u16;

        let mut ambiguity_count = unknown_dimensions;
        if let Some(evidence) = evidence {
            // Count each source-group/span once so duplicate provider fields do
            // not masquerade as independent unresolved evidence.
            let annotations = evidence
                .unresolved_annotations
                .iter()
                .map(|observation| {
                    (
                        observation.origin.source_group.clone(),
                        observation.annotation.span.start,
                        observation.annotation.span.end,
                        observation.annotation.value.clone(),
                    )
                })
                .collect::<std::collections::BTreeSet<_>>();
            let missing = evidence
                .missing_performers
                .iter()
                .map(|name| crate::matching::normalize_single_artist_name(name))
                .filter(|name| !name.is_empty())
                .collect::<std::collections::BTreeSet<_>>();
            let extra = evidence
                .extra_performers
                .iter()
                .map(|name| crate::matching::normalize_single_artist_name(name))
                .filter(|name| !name.is_empty())
                .collect::<std::collections::BTreeSet<_>>();
            ambiguity_count = ambiguity_count
                .saturating_add(annotations.len() as u16)
                .saturating_add(missing.len() as u16)
                .saturating_add(extra.len() as u16)
                .saturating_add(u16::from(evidence.parsing_incomplete));
        }

        Self {
            relationship: assessment.relationship,
            action: assessment.action,
            proof_strength: evidence
                .map(|evidence| evidence.proof_strength)
                .unwrap_or(assessment.proof_strength),
            ambiguity_count,
            alternative_category: 0,
        }
    }

    fn relationship_priority(self) -> u8 {
        match self.relationship {
            MatchRelationship::Exact => 0,
            MatchRelationship::Probable => 1,
            MatchRelationship::Alternative => 2,
            MatchRelationship::Unresolved => 3,
        }
    }

    fn action_priority(self) -> u8 {
        match self.action {
            MatchAction::Accept => 0,
            MatchAction::Inspect => 1,
            MatchAction::Enrich => 2,
            MatchAction::Reject => 3,
        }
    }

    fn proof_priority(self) -> u8 {
        match self.proof_strength {
            ProofStrength::AudioFingerprint => 0,
            ProofStrength::RecordingIdentifier => 1,
            ProofStrength::MetadataOnly => 2,
        }
    }
}
fn assessment(
    store: &Store,
    track: &Track,
    aliases: &[Track],
    isrc_aliases: &[Track],
    known_isrc: Option<&str>,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
) -> MatchAssessment {
    assessment_with_options(
        store,
        track,
        aliases,
        isrc_aliases,
        known_isrc,
        candidate,
        level,
        stage,
        Default::default(),
    )
}
pub fn evaluate(
    track: &Track,
    aliases: &[Track],
    isrc_aliases: &[Track],
    known_isrc: Option<&str>,
    candidate: &Candidate,
    level: MatchLevel,
    store: &Store,
) -> CandidateGateResult {
    let a = assessment(
        store,
        track,
        aliases,
        isrc_aliases,
        known_isrc,
        candidate,
        level,
        MatchStage::Search,
    );
    candidate_gate_result(&a, track, candidate)
}

pub fn evaluate_with_diagnostics(
    track: &Track,
    aliases: &[Track],
    isrc_aliases: &[Track],
    known_isrc: Option<&str>,
    candidate: &Candidate,
    level: MatchLevel,
    store: &Store,
) -> (CandidateGateResult, SharedGateDiagnostic) {
    let a = assessment(
        store,
        track,
        aliases,
        isrc_aliases,
        known_isrc,
        candidate,
        level,
        MatchStage::Search,
    );
    let diagnostic = SharedGateDiagnostic {
        action: a.action,
        relationship: a.relationship,
        reasons: a.reasons.clone(),
        dimensions: a.dimensions.clone(),
    };
    (candidate_gate_result(&a, track, candidate), diagnostic)
}

fn assessment_with_options(
    store: &Store,
    track: &Track,
    aliases: &[Track],
    isrc_aliases: &[Track],
    known_isrc: Option<&str>,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    options: crate::recording_match::FlexibleMatchingOptions,
) -> MatchAssessment {
    let mut result = assess_scoped_comparison(
        store,
        track,
        aliases,
        isrc_aliases,
        known_isrc,
        ScopedComparison {
            candidate,
            primary_credit_override: None,
        },
        level,
        stage,
        options,
    );
    if candidate.provider != "youtube" {
        return result;
    }
    if level != MatchLevel::Exact && result.action != MatchAction::Accept {
        if let Some((mut request, comparison, needs_review)) =
            caption::comparison(store, track, candidate, stage, &result)
        {
            if request.isrc.is_none() && track.provenance["manualFields"]["isrc"] != true {
                request.isrc = known_isrc.map(str::to_owned);
            }
            let mut found =
                recording_match::assess_with_options(&request, &comparison, level, stage, &options);
            if found.dimensions.artists == Comparison::Agree
                && found.dimensions.title == Comparison::Agree
                && matches!(found.action, MatchAction::Accept | MatchAction::Inspect)
                && found.relationship != MatchRelationship::Alternative
            {
                if needs_review {
                    // A complete secondary title is useful for inspection and
                    // Play anyway. It cannot explain the first title by itself.
                    found.action = MatchAction::Inspect;
                    found.relationship = MatchRelationship::Unresolved;
                    found
                        .reasons
                        .push(recording_match::MatchReason::UnresolvedAnnotation);
                }
                found.playback_only = true;
                result = crate::recording_match_context::cap_playback_only(track, level, found);
            }
        }
    }
    if caption::exercise(track, candidate) {
        result.playback_only = true;
        result = crate::recording_match_context::cap_playback_only(track, level, result);
    }
    result
}

struct ScopedComparison<'a> {
    candidate: &'a Candidate,
    primary_credit_override: Option<Vec<String>>,
}

#[allow(clippy::too_many_arguments)]
fn assess_scoped_comparison(
    store: &Store,
    track: &Track,
    aliases: &[Track],
    isrc_aliases: &[Track],
    known_isrc: Option<&str>,
    comparison: ScopedComparison<'_>,
    level: MatchLevel,
    stage: MatchStage,
    options: crate::recording_match::FlexibleMatchingOptions,
) -> MatchAssessment {
    let mut context =
        crate::recording_match_context::AssessmentContext::with_flexible_options(options)
            .for_playback();
    if let Some(performers) = comparison.primary_credit_override {
        context = context.with_primary_credit_override(performers);
    }
    crate::recording_match_context::assess_with_aliases_and_context(
        store,
        track,
        comparison.candidate,
        level,
        stage,
        aliases,
        isrc_aliases,
        known_isrc,
        &[],
        &mut context,
    )
}

fn role_context_candidate(
    track: &Track,
    candidate: &Candidate,
    trace: Option<&super::SourceTrace>,
) -> Option<(Candidate, Vec<String>)> {
    let context = trace?.spotify_track_role_context(track)?;
    let mut projected_candidate = candidate.clone();
    let metadata = projected_candidate.source_metadata.as_ref()?;
    let projected = context.project_candidate_artists(metadata)?;
    let performers = context.performer_names();
    if performers.is_empty() {
        return None;
    }
    let mut projected_metadata = metadata.clone();
    projected_metadata["artists"] = json!(projected);
    if projected_metadata.get("artistNames").is_some() {
        projected_metadata["artistNames"] = json!(projected);
    }
    projected_candidate.source_metadata = Some(projected_metadata);
    Some((projected_candidate, performers))
}

fn discogs_barcode_candidate_context(
    track: &Track,
    candidate: &Candidate,
    stage: MatchStage,
    trace: Option<&super::SourceTrace>,
) -> Option<(Candidate, Vec<String>)> {
    if !trace?.catalog_duration_enriched || candidate.provider != "youtube" {
        return None;
    }
    let proof = &track.provenance["playbackCatalogDurationProof"];
    if proof["provider"] != "discogsAppleCompleteAlbum"
        || proof["releaseDateClaim"] != "barcodeMatched"
    {
        return None;
    }
    let evidence = &proof["evidence"];
    let (first, second) = evidence["appleArtist"].as_str()?.split_once(" & ")?;
    if first.is_empty() || second.is_empty() || second.contains(" & ") {
        return None;
    }
    let performers = vec![first.to_owned(), second.to_owned()];
    let metadata = candidate.source_metadata.as_ref().unwrap_or(&Value::Null);
    let mut extra_composer = None;
    if stage == MatchStage::Resolved {
        // The same caption can appear on a different release. Verify the
        // edition and the complete observed performer set on fresh extraction.
        if metadata["sourceMetadataOrigin"] != "ytDlpFullInfo"
            || metadata["topicAlbum"].as_str() != track.album.as_deref()
            || metadata["topicReleaseDate"] != evidence["appleAlbumDate"]
            || metadata["identityMetadataUncertain"] == true
            || !candidate
                .duration_seconds
                .zip(track.duration_seconds)
                .is_some_and(|(observed, exact)| {
                    observed.is_finite() && (observed - exact).abs() <= 1.5
                })
        {
            return None;
        }
        let credits = metadata["artists"].as_array()?;
        let normalized = |name: &str| crate::matching::normalize_single_artist_name(name);
        let expected = performers
            .iter()
            .map(|name| normalized(name))
            .collect::<std::collections::HashSet<_>>();
        let credited = credits
            .iter()
            .map(|credit| credit.as_str().map(normalized))
            .collect::<Option<std::collections::HashSet<_>>>()?;
        if credited.len() != credits.len() || !expected.is_subset(&credited) {
            return None;
        }
        if credited.len() != expected.len() {
            let composer = evidence["discogsComposer"].as_str()?;
            let composer_key = normalized(composer);
            if credited.len() != expected.len() + 1
                || !credited.contains(&composer_key)
                || expected.contains(&composer_key)
                || normalized(metadata["topicComposer"].as_str()?) != composer_key
            {
                return None;
            }
            extra_composer = Some(composer_key);
        }
        if expected.len() != performers.len() || credited.iter().any(|name| name.is_empty()) {
            return None;
        }
    }
    let catalog_title = evidence["appleTitle"].as_str()?;
    let matches = |title: &str| {
        crate::remote_playlists::catalog_duration_proof::discogs_apple_duration_crosswalk::same_barcode_recording_caption(
            catalog_title, title, evidence["discogsComposer"].as_str(),
        )
    };
    if !matches(&candidate.title) {
        return None;
    }
    let mut projected = candidate.clone();
    projected.title = catalog_title.to_owned();
    if let Some(metadata) = projected.source_metadata.as_mut() {
        for field in ["track", "catalogTitle"] {
            if let Some(title) = metadata[field].as_str() {
                if !matches(title) {
                    return None;
                }
                metadata[field] = json!(catalog_title);
            }
        }
        if let Some(line) = metadata["descriptionCreditLine"].as_str() {
            let mut projected_line = line.replacen(&candidate.title, catalog_title, 1);
            if let Some(composer) = extra_composer.as_deref() {
                projected_line = projected_line
                    .split(" · ")
                    .filter(|part| crate::matching::normalize_single_artist_name(part) != composer)
                    .collect::<Vec<_>>()
                    .join(" · ");
            }
            metadata["descriptionCreditLine"] = json!(projected_line);
        }
        if extra_composer.is_some() {
            metadata["artists"] = json!(performers);
            metadata["artist"] = json!(performers.join(", "));
            metadata["artistCount"] = json!(performers.len());
        }
    }
    Some((projected, performers))
}

/// Spotify can omit the credited name prefix from a numbered movement title.
/// The search projection only aids discovery; extraction must independently
/// confirm the same edition, full roster, and duration before using it.
fn spotify_numbered_movement_caption(
    track: &Track,
    candidate: &Candidate,
    stage: MatchStage,
) -> Option<(Candidate, Vec<String>)> {
    if candidate.provider != "youtube" {
        return None;
    }
    let (album, fingerprint) =
        crate::spotify_catalog_identity::numbered_movement_album_request(track)?;
    crate::spotify_catalog_identity::numbered_movement_caption_matches(
        &fingerprint,
        &candidate.title,
        candidate.duration_seconds?,
    )
    .then_some(())?;
    let mut names = fingerprint
        .artists
        .into_iter()
        .map(|artist| artist.name)
        .collect::<Vec<_>>();
    if stage == MatchStage::Resolved {
        let metadata = candidate.source_metadata.as_ref()?;
        let source_id = candidate.id.strip_prefix("youtube:")?;
        let observed = metadata["artists"].as_array()?;
        if metadata["sourceMetadataOrigin"] != "ytDlpFullInfo"
            || metadata["resolvedProviderId"].as_str() != Some(source_id)
            || metadata["identityMetadataUncertain"] == true
            || metadata["youtubeGeneratedAlbum"].as_str() != Some(album)
            || metadata["artistCount"].as_u64() != Some(observed.len() as u64)
        {
            return None;
        }
        let artist_key = crate::matching::normalize_single_artist_name;
        let expected = names
            .iter()
            .map(|name| artist_key(name))
            .collect::<HashSet<_>>();
        let mut resolved_credits = observed
            .iter()
            .map(|name| name.as_str().map(artist_key))
            .collect::<Option<HashSet<_>>>()?;
        if resolved_credits.len() != observed.len() {
            return None;
        }
        if let Some(composer) = metadata["youtubeGeneratedComposer"].as_str() {
            let composer = artist_key(composer);
            if composer.is_empty() || observed.is_empty() {
                return None;
            }
            if resolved_credits.insert(composer.clone()) {
                names.retain(|name| artist_key(name) != composer);
            }
        }
        let generated = metadata["youtubeGeneratedArtistCredits"].as_array()?;
        let generated_names = generated
            .iter()
            .map(|name| name.as_str().map(artist_key))
            .collect::<Option<HashSet<_>>>()?;
        if expected.contains("")
            || resolved_credits != expected
            || generated.len() != expected.len()
            || generated_names != expected
        {
            return None;
        }
    }
    let mut projected = candidate.clone();
    projected.title = fingerprint.title.clone();
    if let Some(metadata) = projected.source_metadata.as_mut() {
        for field in ["track", "catalogTitle"] {
            if let Some(value) = metadata.get(field) {
                let title = value.as_str()?;
                if !title.eq_ignore_ascii_case(&candidate.title)
                    && !title.eq_ignore_ascii_case(&fingerprint.title)
                {
                    return None;
                }
                metadata[field] = json!(fingerprint.title);
            }
        }
        if let Some(credits) = metadata["descriptionCreditLine"]
            .as_str()
            .and_then(|line| line.strip_prefix(&candidate.title))
            .filter(|rest| rest.starts_with(" · "))
        {
            metadata["descriptionCreditLine"] = json!(format!("{}{credits}", fingerprint.title));
        }
    }
    Some((projected, names))
}

/// The compiled disc proves the full roster. Fresh, distributor-generated
/// source fields still need to establish the work, movement and performers.
fn musicbrainz_apple_movement_performers(
    track: &Track,
    candidate: &Candidate,
) -> Result<Vec<String>, &'static str> {
    let metadata = candidate.source_metadata.as_ref().ok_or("source_context")?;
    let id = candidate
        .id
        .strip_prefix("youtube:")
        .ok_or("source_context")?;
    let channel_id = metadata["channelId"].as_str().ok_or("topic_channel")?;
    let release_day = track.provenance["playbackMusicBrainzAppleDiscProof"]["catalogReleaseDay"]
        .as_str()
        .ok_or("release_day")?;
    let duration_agrees = track
        .duration_seconds
        .zip(candidate.duration_seconds)
        .is_some_and(|(catalog, found)| {
            catalog.is_finite()
                && found.is_finite()
                && catalog > 0.0
                && found > 0.0
                && (catalog - found).abs() <= (catalog * 0.01).min(3.0)
        });
    if candidate.provider != "youtube"
        || candidate.permission == "restricted"
        || id.len() != 11
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        || candidate.url != format!("https://www.youtube.com/watch?v={id}")
        || metadata["provider"] != "youtube"
        || metadata["sourceMetadataOrigin"] != "ytDlpFullInfo"
        || metadata["resolvedProviderId"].as_str() != Some(id)
        || metadata["identityMetadataUncertain"] == true
        || metadata["isPreview"] == true
        || metadata["isFullAlbum"] == true
        || candidate
            .chapters
            .as_ref()
            .is_some_and(|rows| !rows.is_empty())
    {
        return Err("source_context");
    }
    if !metadata["channel"]
        .as_str()
        .is_some_and(|name| name.ends_with(" - Topic"))
        || channel_id.len() != 24
        || !channel_id.starts_with("UC")
        || !channel_id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    {
        return Err("topic_channel");
    }
    if metadata["topicAlbum"].as_str().is_none_or(str::is_empty)
        || metadata["topicReleaseDate"].as_str() != Some(release_day)
    {
        return Err("release_day");
    }
    if metadata["duration"].as_f64() != candidate.duration_seconds || !duration_agrees {
        return Err("duration");
    }
    if metadata["track"].as_str() != Some(candidate.title.as_str())
        || !crate::classical_movement_title::bwv_movement_titles_equivalent(
            &track.title,
            &candidate.title,
        )
        || !metadata["topicComposer"].as_str().is_some_and(|composer| {
            crate::classical_movement_title::bwv_composer_credit_matches(&candidate.title, composer)
        })
    {
        return Err("movement");
    }
    let raw_artists = metadata["artists"].as_array().ok_or("credits")?;
    if raw_artists.len() != 2
        || metadata["artistCount"].as_u64() != Some(2)
        || (!metadata["artistNames"].is_null() && metadata["artistNames"] != metadata["artists"])
    {
        return Err("credits");
    }
    let artists = raw_artists
        .iter()
        .map(|name| name.as_str().map(str::to_owned))
        .collect::<Option<Vec<_>>>()
        .ok_or("credits")?;
    if metadata["descriptionCreditLine"] != format!("{} · {}", candidate.title, artists.join(" · "))
        || metadata["artist"]
            .as_str()
            .is_some_and(|name| !name.is_empty() && name != artists.join(", "))
    {
        return Err("credits");
    }
    let projected = crate::musicbrainz_apple_disc::project_observed_performers(track, &artists)
        .ok_or("performers")?;
    crate::recording_identity::declared_credit_names(&projected).ok_or("performers")
}

fn assessment_with_trace_and_options(
    store: &Store,
    track: &Track,
    aliases: &[Track],
    isrc_aliases: &[Track],
    known_isrc: Option<&str>,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    options: crate::recording_match::FlexibleMatchingOptions,
    trace: Option<&super::SourceTrace>,
) -> MatchAssessment {
    let a = assessment_with_trace_and_options_inner(
        store,
        track,
        aliases,
        isrc_aliases,
        known_isrc,
        candidate,
        level,
        stage,
        options,
        trace,
    );
    // Flat dated captions are scored before refused candidates are
    // removed. Only the later, extracted row may be offered for review.
    if stage == MatchStage::Search
        && !(a.playback_only && caption::dated_credit(candidate).is_some())
    {
        if let Some(trace) = trace {
            trace.remember_search_near_miss(candidate, &a);
        }
    }
    a
}

#[allow(clippy::too_many_arguments)]
fn assessment_with_trace_and_options_inner(
    store: &Store,
    track: &Track,
    aliases: &[Track],
    isrc_aliases: &[Track],
    known_isrc: Option<&str>,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    options: crate::recording_match::FlexibleMatchingOptions,
    trace: Option<&super::SourceTrace>,
) -> MatchAssessment {
    if stage == MatchStage::Search {
        if let Some((projected, _)) = spotify_numbered_movement_caption(track, candidate, stage) {
            return assessment_with_options(
                store,
                track,
                aliases,
                isrc_aliases,
                known_isrc,
                &projected,
                level,
                stage,
                options,
            );
        }
    }
    if let Some((projected_candidate, performers)) =
        discogs_barcode_candidate_context(track, candidate, stage, trace)
            .or_else(|| role_context_candidate(track, candidate, trace))
    {
        assess_scoped_comparison(
            store,
            track,
            aliases,
            isrc_aliases,
            known_isrc,
            ScopedComparison {
                candidate: &projected_candidate,
                primary_credit_override: Some(performers),
            },
            level,
            stage,
            options,
        )
    } else {
        assessment_with_options(
            store,
            track,
            aliases,
            isrc_aliases,
            known_isrc,
            candidate,
            level,
            stage,
            options,
        )
    }
}

pub fn evaluate_with_options(
    track: &Track,
    aliases: &[Track],
    isrc_aliases: &[Track],
    known_isrc: Option<&str>,
    candidate: &Candidate,
    level: MatchLevel,
    store: &Store,
    options: crate::recording_match::FlexibleMatchingOptions,
) -> CandidateGateResult {
    let a = assessment_with_options(
        store,
        track,
        aliases,
        isrc_aliases,
        known_isrc,
        candidate,
        level,
        MatchStage::Search,
        options,
    );
    candidate_gate_result(&a, track, candidate)
}

pub fn evaluate_with_trace_and_options(
    track: &Track,
    aliases: &[Track],
    isrc_aliases: &[Track],
    known_isrc: Option<&str>,
    candidate: &Candidate,
    level: MatchLevel,
    store: &Store,
    options: crate::recording_match::FlexibleMatchingOptions,
    trace: &super::SourceTrace,
) -> CandidateGateResult {
    let a = assessment_with_trace_and_options(
        store,
        track,
        aliases,
        isrc_aliases,
        known_isrc,
        candidate,
        level,
        MatchStage::Search,
        options,
        Some(trace),
    );
    candidate_gate_result(&a, track, candidate)
}

pub fn candidate_has_artist_alias_lookahead(
    track: &Track,
    aliases: &[Track],
    isrc_aliases: &[Track],
    known_isrc: Option<&str>,
    candidate: &Candidate,
    level: MatchLevel,
    store: &Store,
    options: crate::recording_match::FlexibleMatchingOptions,
) -> bool {
    evaluate_with_options(
        track,
        aliases,
        isrc_aliases,
        known_isrc,
        candidate,
        level,
        store,
        options,
    )
    .artist_alias_lookahead
}

pub fn evaluate_with_diagnostics_and_options(
    track: &Track,
    aliases: &[Track],
    isrc_aliases: &[Track],
    known_isrc: Option<&str>,
    candidate: &Candidate,
    level: MatchLevel,
    store: &Store,
    options: crate::recording_match::FlexibleMatchingOptions,
) -> (CandidateGateResult, SharedGateDiagnostic) {
    let a = assessment_with_options(
        store,
        track,
        aliases,
        isrc_aliases,
        known_isrc,
        candidate,
        level,
        MatchStage::Search,
        options,
    );
    let diagnostic = SharedGateDiagnostic {
        action: a.action,
        relationship: a.relationship,
        reasons: a.reasons.clone(),
        dimensions: a.dimensions.clone(),
    };
    (candidate_gate_result(&a, track, candidate), diagnostic)
}

pub fn evaluate_with_diagnostics_trace_and_options(
    track: &Track,
    aliases: &[Track],
    isrc_aliases: &[Track],
    known_isrc: Option<&str>,
    candidate: &Candidate,
    level: MatchLevel,
    store: &Store,
    options: crate::recording_match::FlexibleMatchingOptions,
    trace: &super::SourceTrace,
) -> (CandidateGateResult, SharedGateDiagnostic) {
    let a = assessment_with_trace_and_options(
        store,
        track,
        aliases,
        isrc_aliases,
        known_isrc,
        candidate,
        level,
        MatchStage::Search,
        options,
        Some(trace),
    );
    let diagnostic = SharedGateDiagnostic {
        action: a.action,
        relationship: a.relationship,
        reasons: a.reasons.clone(),
        dimensions: a.dimensions.clone(),
    };
    (candidate_gate_result(&a, track, candidate), diagnostic)
}

fn candidate_gate_result(
    a: &MatchAssessment,
    track: &Track,
    candidate: &Candidate,
) -> CandidateGateResult {
    let inspection_lead = !matches!(a.action, MatchAction::Inspect | MatchAction::Accept)
        && (truncated_title_lead_admissible(a, track, candidate)
            || caption_boundary_lead_admissible(a, track, candidate)
            || title_performer_lead_admissible(a, track, candidate));
    let path = if inspection_lead {
        // Caption boundaries and truncated titles supply retrieval leads only:
        // the extractor's full-info identity verification must still pass.
        CandidateGatePath::PolicyInspect
    } else if !matches!(a.action, MatchAction::Inspect | MatchAction::Accept) {
        CandidateGatePath::Rejected
    } else {
        // Keep ranking tied to the shared assessment's relationship/action facts.
        // In particular, a numerically weaker alternative may be inspected or
        // accepted in Flexible mode, but cannot outrank an exact same recording.
        match a.relationship {
            MatchRelationship::Exact => CandidateGatePath::PolicyExact,
            MatchRelationship::Probable => CandidateGatePath::PolicyProbable,
            MatchRelationship::Alternative => CandidateGatePath::PolicyAlternative,
            MatchRelationship::Unresolved => CandidateGatePath::PolicyInspect,
        }
    };
    let artist_alias_lookahead = artist_alias_lookahead_gap(a);
    let mut shared = SharedEvidenceRank::from_assessment(a);
    shared.alternative_category = recording_match::alternative_rank(a, track, candidate);
    if inspection_lead {
        shared.relationship = MatchRelationship::Unresolved;
        shared.action = MatchAction::Inspect;
        shared.proof_strength = ProofStrength::MetadataOnly;
        shared.alternative_category = 0;
    }
    CandidateGateResult {
        path,
        shared,
        artist_alias_lookahead,
    }
}

/// A flat YouTube search title cut by the platform ("..." or an ellipsis after
/// roughly 100 characters) whose visible, folded text is a long strict prefix of
/// the requested title with its version. The unclosed parenthetical in such a
/// title defeats annotation parsing, so the comparison reports a title conflict
/// even for the official upload.
pub fn truncated_title_lead_shape(track: &Track, candidate: &Candidate) -> bool {
    if candidate.provider != "youtube" {
        return false;
    }
    let title = candidate.title.trim();
    let Some(visible) = title
        .strip_suffix("...")
        .or_else(|| title.strip_suffix('\u{2026}'))
    else {
        return false;
    };
    let fold = |value: &str| crate::matching::normalize_title_ignoring_intraword_apostrophes(value);
    let visible = fold(visible);
    if visible.chars().count() < TRUNCATED_TITLE_LEAD_MIN_PREFIX_CHARS {
        return false;
    }
    let mut requested = track.title.clone();
    if let Some(version) = track
        .version
        .as_deref()
        .map(str::trim)
        .filter(|version| !version.is_empty())
    {
        if !fold(&requested).contains(&fold(version)) {
            requested.push(' ');
            requested.push_str(version);
        }
    }
    let requested = fold(&requested);
    requested.len() > visible.len() && requested.starts_with(&visible)
}

const TRUNCATED_TITLE_LEAD_MIN_PREFIX_CHARS: usize = 64;

/// Fresh yt-dlp full info must name a `track` that strictly extends the visible
/// text of the truncated flat title.
fn truncated_title_full_info_extends(flat: &Candidate, resolved: &Candidate) -> bool {
    let fold = |value: &str| crate::matching::normalize_title_ignoring_intraword_apostrophes(value);
    let title = flat.title.trim();
    let Some(visible) = title
        .strip_suffix("...")
        .or_else(|| title.strip_suffix('\u{2026}'))
    else {
        return false;
    };
    let visible = fold(visible);
    let Some(metadata) = resolved.source_metadata.as_ref() else {
        return false;
    };
    metadata["sourceMetadataOrigin"] == "ytDlpFullInfo"
        && metadata["track"]
            .as_str()
            .map(fold)
            .is_some_and(|track| track.len() > visible.len() && track.starts_with(&visible))
}

/// An exact title-first or numbered artist-first caption can be worth fetching
/// even when the flat row has no independent artist credit. This changes only
/// search admission: it supplies no artist proof and never accepts the recording.
fn caption_boundary_lead_admissible(
    assessment: &MatchAssessment,
    track: &Track,
    candidate: &Candidate,
) -> bool {
    if candidate.provider != "youtube"
        || candidate.title.len() > 512
        || recording_match::request_has_version_marker(track)
        || recording_match::candidate_has_version_marker(track, candidate)
        || !title_conflict_lead_admissible(assessment, track, candidate)
        || !track
            .duration_seconds
            .zip(candidate.duration_seconds)
            .is_some_and(|(expected, observed)| (expected - observed).abs() <= 5.0)
    {
        return false;
    }
    let title_key = burrata_core::recording_identity::title_search_fold;
    let artist_key = burrata_core::recording_identity::artist_search_fold;
    let title = title_key(&track.title);
    let artist = artist_key(&track.artist);
    // Short/common text is too ambiguous to justify another extraction.
    if title.chars().count() < 10
        || title.split_whitespace().count() < 3
        || artist.split_whitespace().count() < 2
    {
        return false;
    }
    for separator in [" - ", " – ", " — "] {
        if let Some((left, right)) = candidate.title.split_once(separator) {
            if title_key(left) == title && artist_key(right) == artist {
                return true;
            }
        }
    }
    let Some((left, numbered)) = candidate.title.split_once(" / ") else {
        return false;
    };
    if artist_key(left) != artist {
        return false;
    }
    let Some((number, right)) = numbered.split_once('-') else {
        return false;
    };
    let number = number.trim();
    !number.is_empty()
        && number.len() <= 3
        && number.bytes().all(|c| c.is_ascii_digit())
        && number.parse::<u16>().is_ok_and(|n| n > 0)
        && title_key(right.trim()) == title
}

/// A "Title Performer" caption without a separator hides the other requested
/// performers in the description, which flat rows lack. Fetch it: only the
/// extractor's full info can then confirm the roster.
fn title_performer_lead_admissible(
    assessment: &MatchAssessment,
    track: &Track,
    candidate: &Candidate,
) -> bool {
    // The matcher marks a longer upload it could accept once the description
    // confirms every performer.
    let longer = assessment
        .reasons
        .contains(&recording_match::MatchReason::RuntimeVarianceAccepted);
    recording_match::youtube_title_performer_inspection_hint(track, candidate)
        && title_conflict_lead_admissible_with_runtime(assessment, track, candidate, longer)
}

/// Search-gate admission of a truncated-title lead. Only a title conflict may
/// have rejected the row; every other conflict keeps it rejected. The runtime
/// must agree and the visible text must not introduce an unrequested version.
fn truncated_title_lead_admissible(
    assessment: &MatchAssessment,
    track: &Track,
    candidate: &Candidate,
) -> bool {
    truncated_title_lead_shape(track, candidate)
        && title_conflict_lead_admissible(assessment, track, candidate)
}

fn title_conflict_lead_admissible(
    assessment: &MatchAssessment,
    track: &Track,
    candidate: &Candidate,
) -> bool {
    title_conflict_lead_admissible_with_runtime(assessment, track, candidate, false)
}

fn title_conflict_lead_admissible_with_runtime(
    assessment: &MatchAssessment,
    track: &Track,
    candidate: &Candidate,
    runtime_accepted: bool,
) -> bool {
    assessment.action == MatchAction::Reject
        && assessment
            .reasons
            .contains(&crate::recording_match::MatchReason::TitleConflict)
        && !assessment.reasons.iter().any(|reason| {
            matches!(
                reason,
                crate::recording_match::MatchReason::SourceIdentityConflict
                    | crate::recording_match::MatchReason::ConflictingRequestIdentifiers
                    | crate::recording_match::MatchReason::SoundtrackWorkConflict
                    | crate::recording_match::MatchReason::ArtistConflict
                    | crate::recording_match::MatchReason::GuestConflict
                    | crate::recording_match::MatchReason::VersionConflict
                    | crate::recording_match::MatchReason::IsrcConflict
                    | crate::recording_match::MatchReason::ConflictingRequestVersions
                    | crate::recording_match::MatchReason::ConflictingCandidateVersions
            ) || *reason == crate::recording_match::MatchReason::RuntimeConflict
                && !runtime_accepted
        })
        && (runtime_accepted
            || track
                .duration_seconds
                .zip(candidate.duration_seconds)
                .is_some_and(|(expected, observed)| {
                    recording_match::runtime_close(expected, observed)
                }))
        && (recording_match::request_has_version_marker(track)
            || !recording_match::candidate_has_version_marker(track, candidate))
}

fn artist_alias_lookahead_gap(assessment: &MatchAssessment) -> bool {
    let dimensions = assessment
        .evidence
        .as_ref()
        .map(|evidence| &evidence.dimensions)
        .unwrap_or(&assessment.dimensions);
    assessment.action == MatchAction::Inspect
        && assessment.relationship == MatchRelationship::Unresolved
        && dimensions.title == crate::recording_match::Comparison::Agree
        && dimensions.runtime == crate::recording_match::Comparison::Agree
        && dimensions.artists != crate::recording_match::Comparison::Conflict
        && dimensions.guests != crate::recording_match::Comparison::Conflict
        && (dimensions.artists == crate::recording_match::Comparison::Unknown
            || dimensions.guests == crate::recording_match::Comparison::Unknown)
        && dimensions.version != crate::recording_match::Comparison::Conflict
        && dimensions.isrc != crate::recording_match::Comparison::Conflict
        && !assessment.reasons.iter().any(|reason| {
            matches!(
                reason,
                crate::recording_match::MatchReason::SourceIdentityConflict
                    | crate::recording_match::MatchReason::ConflictingRequestIdentifiers
                    | crate::recording_match::MatchReason::TitleConflict
                    | crate::recording_match::MatchReason::SoundtrackWorkConflict
                    | crate::recording_match::MatchReason::ArtistConflict
                    | crate::recording_match::MatchReason::GuestConflict
                    | crate::recording_match::MatchReason::VersionConflict
                    | crate::recording_match::MatchReason::IsrcConflict
                    | crate::recording_match::MatchReason::RuntimeConflict
                    | crate::recording_match::MatchReason::ConflictingRequestVersions
                    | crate::recording_match::MatchReason::ConflictingCandidateVersions
            )
        })
}
fn candidate_gate_class_rank(result: CandidateGateResult) -> u8 {
    match result.path {
        CandidateGatePath::PolicyExact
        | CandidateGatePath::RecordingCanonical
        | CandidateGatePath::RecordingVerifiedAlias => 0,
        CandidateGatePath::PolicyProbable
        | CandidateGatePath::TopicCanonical
        | CandidateGatePath::TopicVerifiedAlias
        | CandidateGatePath::MusicCatalogLocator => 1,
        CandidateGatePath::PolicyInspect => 2,
        CandidateGatePath::ProvisionalCanonical
        | CandidateGatePath::ProvisionalVerifiedAlias
        | CandidateGatePath::PolicyAlternative => 3,
        CandidateGatePath::Rejected => 4,
    }
}

fn candidate_uploader_authority_rank(track: &Track, candidate: &Candidate) -> u8 {
    let meta = candidate
        .source_metadata
        .as_ref()
        .unwrap_or(&serde_json::Value::Null);
    let is_topic = crate::source_fallback::is_topic_playback_candidate(track, candidate)
        || meta["topicChannel"].as_bool() == Some(true)
        || candidate
            .uploader
            .as_deref()
            .or_else(|| meta["channel"].as_str())
            .is_some_and(|name| name.trim_end().ends_with("- Topic"));
    if is_topic {
        0
    } else if recording_match::candidate_is_official_or_verified_artist(candidate) {
        1
    } else {
        2
    }
}

fn candidate_runtime_rank(track: &Track, candidate: &Candidate) -> u8 {
    let valid =
        |value: Option<f64>| value.filter(|duration| duration.is_finite() && *duration > 0.0);
    let meta_duration = candidate
        .source_metadata
        .as_ref()
        .and_then(|meta| meta["duration"].as_f64());
    match (
        valid(track.duration_seconds),
        valid(candidate.duration_seconds.or(meta_duration)),
    ) {
        (Some(expected), Some(actual)) if recording_match::runtime_close(expected, actual) => 0,
        (Some(_), Some(_)) => 2,
        _ => 1,
    }
}

fn candidate_unrequested_version_rank(track: &Track, candidate: &Candidate) -> u8 {
    if recording_match::request_has_version_marker(track) {
        0
    } else {
        u8::from(recording_match::candidate_has_version_marker(
            track, candidate,
        ))
    }
}

pub fn candidate_order_reason(
    track: &Track,
    candidate: &Candidate,
    result: CandidateGateResult,
) -> &'static str {
    if caption::exercise(track, candidate) {
        return "exercise_last";
    }
    let is_topic = candidate_uploader_authority_rank(track, candidate) == 0;
    let runtime_conflict = candidate_runtime_rank(track, candidate) == 2;
    let version_conflict = candidate_unrequested_version_rank(track, candidate) == 1;
    match result.path {
        CandidateGatePath::PolicyExact
        | CandidateGatePath::RecordingCanonical
        | CandidateGatePath::RecordingVerifiedAlias => {
            if is_topic {
                "policy_exact_topic"
            } else {
                "policy_exact"
            }
        }
        CandidateGatePath::PolicyProbable
        | CandidateGatePath::TopicCanonical
        | CandidateGatePath::TopicVerifiedAlias
        | CandidateGatePath::MusicCatalogLocator => {
            if is_topic {
                "policy_probable_topic"
            } else if candidate_uploader_authority_rank(track, candidate) == 1 {
                "policy_probable_verified"
            } else {
                "policy_probable"
            }
        }
        CandidateGatePath::PolicyInspect => {
            if version_conflict {
                "policy_inspect_version_conflict"
            } else if runtime_conflict {
                "policy_inspect_runtime_conflict"
            } else if is_topic {
                "policy_inspect_topic"
            } else {
                "policy_inspect"
            }
        }
        CandidateGatePath::PolicyAlternative => "policy_alternative",
        CandidateGatePath::ProvisionalCanonical | CandidateGatePath::ProvisionalVerifiedAlias => {
            "provisional"
        }
        CandidateGatePath::Rejected => "rejected",
    }
}

/// After an over-long pinned album video was rejected (`playbackPreferMusicSong`),
/// an accepted YouTube Music catalogue song whose runtime is within 3 s of the
/// request is the best possible source: rank it above every other candidate.
/// Without the marker this rank is neutral.
pub fn candidate_music_song_rank(track: &Track, candidate: &Candidate, accepted: bool) -> u8 {
    let meta = candidate
        .source_metadata
        .as_ref()
        .unwrap_or(&serde_json::Value::Null);
    if track.provenance["playbackPreferMusicSong"] != true {
        return 1;
    }
    let song = accepted && meta["playbackMusicCatalogCandidate"].as_bool() == Some(true);
    let close = match (
        track
            .duration_seconds
            .filter(|value| value.is_finite() && *value > 0.0),
        candidate
            .duration_seconds
            .or(meta["catalogDurationSeconds"].as_f64())
            .filter(|value| value.is_finite() && *value > 0.0),
    ) {
        (Some(expected), Some(actual)) => (expected - actual).abs() <= 3.0,
        _ => false,
    };
    u8::from(!(song && close))
}

/// True for captions such as "(Official Video)", "Official Music Video",
/// "(Video)" or a standalone "MV".
pub fn title_looks_like_music_video(title: &str) -> bool {
    let lower = title.to_lowercase();
    lower.contains("official video")
        || lower.contains("official music video")
        || lower.contains("(video)")
        || lower
            .split(|c: char| !c.is_alphanumeric())
            .any(|word| word == "mv")
}

/// Ordering penalty for music-video captions when the runtime also differs
/// from the catalogue by more than 15 s.
pub fn candidate_music_video_penalty(track: &Track, candidate: &Candidate) -> u8 {
    if track.provenance["playbackPreferMusicSong"] != true {
        return 0;
    }
    let meta = candidate
        .source_metadata
        .as_ref()
        .unwrap_or(&serde_json::Value::Null);
    let differs = match (
        track
            .duration_seconds
            .filter(|value| value.is_finite() && *value > 0.0),
        candidate
            .duration_seconds
            .or(meta["duration"].as_f64())
            .filter(|value| value.is_finite() && *value > 0.0),
    ) {
        (Some(expected), Some(actual)) => (expected - actual).abs() > 15.0,
        _ => false,
    };
    u8::from(differs && title_looks_like_music_video(&candidate.title))
}

pub fn priority(
    _track: &Track,
    candidate: &Candidate,
    result: CandidateGateResult,
    _level: MatchLevel,
) -> (
    u8,
    (u8, u8, u8, u8, u8, u8, u8),
    (u8, u8, u8, u8, u64),
    (u8, u16, u8, u8, u8),
) {
    let source_preference = if result.shared.relationship == MatchRelationship::Alternative {
        4
    } else if result.shared.proof_strength != ProofStrength::MetadataOnly {
        0
    } else if result.path.accepted()
        && crate::youtube_recording_metadata::preferred_album_locator(_track, candidate)
    {
        1
    } else if result.path.accepted()
        && crate::youtube_recording_metadata::preferred_recording_locator(_track, candidate)
    {
        2
    } else {
        3
    };
    let topic_priority =
        if crate::source_fallback::is_exact_versioned_topic_candidate(_track, candidate) {
            0
        } else {
            1
        };
    let duration_delta = if _level == MatchLevel::Flexible {
        match (_track.duration_seconds, candidate.duration_seconds) {
            (Some(a), Some(b)) if a.is_finite() && b.is_finite() && a >= 0. && b >= 0. => {
                ((a - b).abs() * 1000.).min(u64::MAX as f64) as u64
            }
            _ => u64::MAX,
        }
    } else {
        0
    };
    let gate_class = candidate_gate_class_rank(result);
    let is_alternative = result.shared.relationship == MatchRelationship::Alternative;
    let uploader_authority = if is_alternative {
        0
    } else {
        candidate_uploader_authority_rank(_track, candidate)
    };
    let runtime_agreement = if is_alternative {
        0
    } else {
        candidate_runtime_rank(_track, candidate)
    };
    let unrequested_version = if is_alternative {
        0
    } else {
        candidate_unrequested_version_rank(_track, candidate)
    };
    let (relationship, action, proof, ambiguity, path, topic) =
        shared_priority(result.shared, result.path, topic_priority);
    let presenter_priority = u8::from(
        _level == MatchLevel::Exact
            || result.path != CandidateGatePath::PolicyInspect
            || !(recording_match::youtube_presenter_inspection_hint(_track, candidate)
                || recording_match::youtube_title_performer_inspection_hint(_track, candidate)),
    );
    // Only two extraction attempts exist: among equally assessed candidates,
    // spend them on the most plausible (runtime, artist channel signal,
    // album, version tags). Ordering only; acceptance is unchanged.
    let plausibility = recording_match::search_plausibility_penalty(_track, candidate);
    // Where the release decides which recording an upload is, spend the
    // attempts on uploads from the requested release first.
    let other_release = u8::from(
        recording_match::classical_release_decides(_track)
            && !recording_match::classical_release_confirmed(_track, candidate),
    );
    (
        other_release,
        (
            if caption::exercise(_track, candidate) {
                2
            } else {
                candidate_music_song_rank(_track, candidate, result.path.accepted())
            },
            candidate_music_video_penalty(_track, candidate),
            gate_class,
            uploader_authority,
            runtime_agreement,
            unrequested_version,
            relationship,
        ),
        (
            result.shared.alternative_category,
            proof,
            source_preference,
            plausibility,
            duration_delta,
        ),
        (action, ambiguity, presenter_priority, path, topic),
    )
}

fn shared_priority(
    shared: SharedEvidenceRank,
    path: CandidateGatePath,
    topic_priority: u8,
) -> (u8, u8, u8, u16, u8, u8) {
    (
        shared.relationship_priority(),
        shared.action_priority(),
        shared.proof_priority(),
        shared.ambiguity_count,
        path.evidence_priority(),
        topic_priority,
    )
}
pub fn accept(
    track: &Track,
    aliases: &[Track],
    isrc_aliases: &[Track],
    known_isrc: Option<&str>,
    candidate: &mut Candidate,
    audio: &acquisition::PreviewAudio,
    required: bool,
    level: MatchLevel,
    store: &Store,
) -> bool {
    verify(
        track,
        aliases,
        isrc_aliases,
        known_isrc,
        candidate,
        audio,
        required,
        level,
        store,
    )
    .is_some()
}
pub fn verify(
    track: &Track,
    aliases: &[Track],
    isrc_aliases: &[Track],
    known_isrc: Option<&str>,
    candidate: &mut Candidate,
    audio: &acquisition::PreviewAudio,
    required: bool,
    level: MatchLevel,
    store: &Store,
) -> Option<VerifiedRecordingProof> {
    verify_with_discogs_credit_variant(
        track,
        aliases,
        isrc_aliases,
        known_isrc,
        candidate,
        audio,
        required,
        level,
        store,
        None,
    )
}

pub fn verify_with_discogs_credit_variant(
    track: &Track,
    aliases: &[Track],
    isrc_aliases: &[Track],
    known_isrc: Option<&str>,
    candidate: &mut Candidate,
    audio: &acquisition::PreviewAudio,
    required: bool,
    level: MatchLevel,
    store: &Store,
    discogs_credit_variant: Option<&crate::recording_identity::VerifiedArtistCreditSetVariant>,
) -> Option<VerifiedRecordingProof> {
    let mut resolved = candidate.clone();
    // Public Bandcamp links carry a page URL before its numeric track ID is
    // available. Bind that ID only after the page resolver returns it.
    if resolved.provider == "bandcamp" && resolved.id.is_empty() {
        crate::bandcamp::validate_track_page_url(&resolved.url).ok()?;
        let id = audio.resolved_provider_id.as_deref()?;
        if id.is_empty()
            || id.len() > 20
            || !id.bytes().all(|b| b.is_ascii_digit())
            || id.parse::<u64>().ok()? == 0
        {
            return None;
        }
        resolved.id = format!("bandcamp:{id}");
    }
    if required && resolved.provider == "bandcamp" {
        // This artist is returned by the fresh artist-hosted page, rather than
        // inferred from an uploader caption. A matching display caption must
        // never override a contradictory page artist.
        let metadata = audio.source_metadata.as_ref()?;
        let artist = metadata["artist"]
            .as_str()
            .or(metadata["channel"].as_str())
            .or(metadata["uploader"].as_str())?;
        let artist = crate::source_fallback::normalize_artist_credit(artist);
        let agrees = |expected: &Track| {
            !artist.is_empty()
                && artist == crate::source_fallback::normalize_artist_credit(&expected.artist)
        };
        if !agrees(track)
            && !aliases
                .iter()
                .filter(|variant| {
                    valid_artist_alias_variant_with_proof(track, variant, isrc_aliases)
                })
                .any(agrees)
        {
            return None;
        }
    }
    let extractor = matches!(
        candidate.provider.as_str(),
        "youtube" | "soundcloud" | "bandcamp"
    );
    let expected_id = resolved.id.split_once(':')?.1.to_owned();
    if audio
        .resolved_provider_id
        .as_deref()
        .is_some_and(|id| id != expected_id)
    {
        return None;
    }
    if extractor {
        if audio.resolved_provider_id.as_deref() != Some(expected_id.as_str())
            || audio.resolved_title.as_deref().is_none_or(str::is_empty)
        {
            return None;
        }
        resolved.source_metadata = audio.source_metadata.clone();
        resolved.title = audio.resolved_title.clone()?;
        resolved.duration_seconds = audio.duration_seconds;
        resolved.uploader = audio
            .source_metadata
            .as_ref()
            .and_then(|m| m["channel"].as_str().or(m["uploader"].as_str()))
            .map(str::to_owned);
    }
    if let Some(chapters) = &audio.chapters {
        resolved.chapters = Some(chapters.clone());
    }
    if !required {
        *candidate = resolved;
        return Some(VerifiedRecordingProof {
            kind: RecordingProofKind::ExplicitSource,
            playback_only: false,
        });
    }
    if !crate::youtube_recording_metadata::catalog_context_matches_request(
        track,
        resolved.source_metadata.as_ref().unwrap_or(&Value::Null),
    ) {
        return None;
    }
    let a = if let Some(variant) = discogs_credit_variant {
        crate::recording_match_context::assess_with_artist_credit_set_variant(
            store,
            track,
            &resolved,
            level,
            MatchStage::Resolved,
            aliases,
            isrc_aliases,
            known_isrc,
            variant,
        )
    } else {
        assessment(
            store,
            track,
            aliases,
            isrc_aliases,
            known_isrc,
            &resolved,
            level,
            MatchStage::Resolved,
        )
    };
    if a.action != MatchAction::Accept {
        return None;
    }
    Some(finish_accepted_verification(
        track,
        candidate,
        resolved,
        &a,
        level,
        Some(store),
        extractor,
        &expected_id,
    ))
}

pub fn verify_with_discogs_credit_variant_and_options(
    track: &Track,
    aliases: &[Track],
    isrc_aliases: &[Track],
    known_isrc: Option<&str>,
    candidate: &mut Candidate,
    audio: &acquisition::PreviewAudio,
    required: bool,
    level: MatchLevel,
    store: &Store,
    discogs_credit_variant: Option<&crate::recording_identity::VerifiedArtistCreditSetVariant>,
    options: crate::recording_match::FlexibleMatchingOptions,
) -> Option<VerifiedRecordingProof> {
    verify_with_discogs_credit_variant_and_options_traced(
        track,
        aliases,
        isrc_aliases,
        known_isrc,
        candidate,
        audio,
        required,
        level,
        store,
        discogs_credit_variant,
        options,
        None,
    )
}

pub fn verify_with_discogs_credit_variant_and_options_traced(
    track: &Track,
    aliases: &[Track],
    isrc_aliases: &[Track],
    known_isrc: Option<&str>,
    candidate: &mut Candidate,
    audio: &acquisition::PreviewAudio,
    required: bool,
    level: MatchLevel,
    store: &Store,
    discogs_credit_variant: Option<&crate::recording_identity::VerifiedArtistCreditSetVariant>,
    options: crate::recording_match::FlexibleMatchingOptions,
    trace: Option<&super::SourceTrace>,
) -> Option<VerifiedRecordingProof> {
    let mut resolved = candidate.clone();
    // Public Bandcamp links carry a page URL before its numeric track ID is
    // available. Bind that ID only after the page resolver returns it.
    if resolved.provider == "bandcamp" && resolved.id.is_empty() {
        crate::bandcamp::validate_track_page_url(&resolved.url).ok()?;
        let id = audio.resolved_provider_id.as_deref()?;
        if id.is_empty()
            || id.len() > 20
            || !id.bytes().all(|b| b.is_ascii_digit())
            || id.parse::<u64>().ok()? == 0
        {
            return None;
        }
        resolved.id = format!("bandcamp:{id}");
    }
    if required && resolved.provider == "bandcamp" {
        // This artist is returned by the fresh artist-hosted page, rather than
        // inferred from an uploader caption. A matching display caption must
        // never override a contradictory page artist.
        let metadata = audio.source_metadata.as_ref()?;
        let artist = metadata["artist"]
            .as_str()
            .or(metadata["channel"].as_str())
            .or(metadata["uploader"].as_str())?;
        let artist = crate::source_fallback::normalize_artist_credit(artist);
        let agrees = |expected: &Track| {
            !artist.is_empty()
                && artist == crate::source_fallback::normalize_artist_credit(&expected.artist)
        };
        if !agrees(track)
            && !aliases
                .iter()
                .filter(|variant| {
                    valid_artist_alias_variant_with_proof(track, variant, isrc_aliases)
                })
                .any(agrees)
        {
            return None;
        }
    }
    let extractor = matches!(
        candidate.provider.as_str(),
        "youtube" | "soundcloud" | "bandcamp"
    );
    let expected_id = resolved.id.split_once(':')?.1.to_owned();
    if audio
        .resolved_provider_id
        .as_deref()
        .is_some_and(|id| id != expected_id)
    {
        return None;
    }
    if extractor {
        if audio.resolved_provider_id.as_deref() != Some(expected_id.as_str())
            || audio.resolved_title.as_deref().is_none_or(str::is_empty)
        {
            return None;
        }
        resolved.source_metadata = audio.source_metadata.clone();
        resolved.title = audio.resolved_title.clone()?;
        resolved.duration_seconds = audio.duration_seconds;
        resolved.uploader = audio
            .source_metadata
            .as_ref()
            .and_then(|m| m["channel"].as_str().or(m["uploader"].as_str()))
            .map(str::to_owned);
    }
    if let Some(chapters) = &audio.chapters {
        resolved.chapters = Some(chapters.clone());
    }
    if !required {
        *candidate = resolved;
        return Some(VerifiedRecordingProof {
            kind: RecordingProofKind::ExplicitSource,
            playback_only: false,
        });
    }
    // A truncated flat title is only a lead: the fresh full info must carry the
    // complete track name that extends the visible text.
    if extractor
        && truncated_title_lead_shape(track, candidate)
        && !truncated_title_full_info_extends(candidate, &resolved)
    {
        return None;
    }
    if extractor && truncated_title_lead_shape(track, candidate) {
        if let Some(trace) = trace {
            trace.event(
                "truncated_title_resolved_from_track",
                &resolved.provider,
                json!({"truncatedTitleLead": true}),
            );
        }
    }
    let verified_classical_source = resolved.provider == "youtube"
        && trace.and_then(|value| value.classical_disc_track.as_deref()) == Some(track);
    if !crate::youtube_recording_metadata::catalog_context_matches_request(
        track,
        resolved.source_metadata.as_ref().unwrap_or(&Value::Null),
    ) {
        if let Some(trace) = trace.filter(|_| verified_classical_source) {
            trace.event(
                "classical_source_proof_rejected",
                "youtube",
                json!({"classicalProofGate": "catalog_context"}),
            );
        }
        return None;
    }
    let role_credit_assessment = if verified_classical_source {
        let performers = match musicbrainz_apple_movement_performers(track, &resolved) {
            Ok(performers) => performers,
            Err(gate) => {
                if let Some(trace) = trace {
                    trace.event(
                        "classical_source_proof_rejected",
                        "youtube",
                        json!({"classicalProofGate": gate}),
                    );
                }
                return None;
            }
        };
        Some((resolved.clone(), performers))
    } else if discogs_credit_variant.is_none() {
        discogs_barcode_candidate_context(track, &resolved, MatchStage::Resolved, trace)
            .or_else(|| spotify_numbered_movement_caption(track, &resolved, MatchStage::Resolved))
            .or_else(|| role_context_candidate(track, &resolved, trace))
    } else {
        None
    };
    let a = if let Some(variant) = discogs_credit_variant {
        crate::recording_match_context::assess_with_artist_credit_set_variant_and_options(
            store,
            track,
            &resolved,
            level,
            MatchStage::Resolved,
            aliases,
            isrc_aliases,
            known_isrc,
            variant,
            &options,
        )
    } else if let Some((comparison_candidate, performers)) = role_credit_assessment.as_ref() {
        assess_scoped_comparison(
            store,
            track,
            aliases,
            isrc_aliases,
            known_isrc,
            ScopedComparison {
                candidate: comparison_candidate,
                primary_credit_override: Some(performers.clone()),
            },
            level,
            MatchStage::Resolved,
            options,
        )
    } else {
        assessment_with_options(
            store,
            track,
            aliases,
            isrc_aliases,
            known_isrc,
            &resolved,
            level,
            MatchStage::Resolved,
            options,
        )
    };
    if let Some(trace) = trace {
        trace.record_resolved_assessment(&resolved.provider, &a);
        if resolved.provider == "soundcloud" && trace.is_enabled() {
            trace.event(
                "soundcloud_credit_evidence",
                "soundcloud",
                soundcloud_credit_details(track, &resolved, &a),
            );
        }
    }
    // A Deezer nominee's metadata is a retrieval hint. Even an acceptable
    // fresh assessment needs a fingerprint before any success evidence.
    if let Some(trace) = trace.filter(|trace| trace.release_recovery_nomination) {
        let mut pending = a;
        if pending.action == MatchAction::Accept {
            pending.action = MatchAction::Inspect;
        }
        trace.remember_resolved_rejection(&resolved, &pending);
        return None;
    }
    if a.action != MatchAction::Accept {
        if let Some(trace) = trace {
            trace.remember_resolved_rejection(&resolved, &a);
        }
        return None;
    }
    Some(finish_accepted_verification(
        track,
        candidate,
        resolved,
        &a,
        level,
        Some(store),
        extractor,
        &expected_id,
    ))
}

/// Accept a candidate whose Resolved verdict was held back only by uncertain
/// identity metadata, after AcoustID matched its extracted audio to the
/// requested recording. The persisted assessment records the audio proof.
pub fn accept_with_audio_fingerprint(
    track: &Track,
    candidate: &mut Candidate,
    rejection: super::ResolvedRejection,
    level: MatchLevel,
    evidence_store: Option<&Store>,
    recording_id: &str,
    score: f64,
) -> Option<VerifiedRecordingProof> {
    let super::ResolvedRejection {
        mut resolved,
        mut assessment,
    } = rejection;
    if resolved.id != candidate.id
        || !crate::acoustid_verification::metadata_only_blockers(&assessment)
        || crate::acoustid_verification::ExpectedRecording::from_track(track)
            .and_then(|expected| expected.recording_id)
            .is_some_and(|expected| !expected.eq_ignore_ascii_case(recording_id))
    {
        return None;
    }
    let expected_id = resolved.id.split_once(':')?.1.to_owned();
    assessment.action = MatchAction::Accept;
    assessment.proof_strength = crate::recording_match::ProofStrength::AudioFingerprint;
    if assessment.relationship == crate::recording_match::MatchRelationship::Unresolved {
        assessment.relationship = crate::recording_match::MatchRelationship::Probable;
    }
    let metadata = resolved.source_metadata.get_or_insert_with(|| json!({}));
    if !metadata.is_object() {
        *metadata = json!({});
    }
    metadata["audioFingerprint"] =
        json!({"provider":"acoustid","recordingId":recording_id,"score":score});
    Some(finish_accepted_verification(
        track,
        candidate,
        resolved,
        &assessment,
        level,
        evidence_store,
        true,
        &expected_id,
    ))
}

/// Official-release proof: a "Provided to YouTube" upload (a label release
/// delivered through the distributor, source-bound and credited by the
/// extractor) whose generated album, YouTube Music album position and runtime
/// (+-2 s) all equal the request's counts as exact version proof without an
/// audio fingerprint. The title, artists and runtime already agree and nothing
/// conflicts (`metadata_only_blockers`); a different recording of the same
/// title cannot share the release, track slot and runtime.
pub fn official_release_proof(track: &Track, rejection: &super::ResolvedRejection) -> bool {
    if !crate::acoustid_verification::metadata_only_blockers(&rejection.assessment)
        || track.playback_range.is_some()
        || rejection.assessment.playback_only
        || crate::radio_song::is_playback_lead(track)
    {
        return false;
    }
    let candidate = &rejection.resolved;
    let (Some(meta), Some(id)) = (
        candidate.source_metadata.as_ref(),
        candidate.id.strip_prefix("youtube:"),
    ) else {
        return false;
    };
    let norm = crate::matching::normalize;
    let Some(album) = track
        .album
        .as_deref()
        .map(norm)
        .filter(|album| !album.is_empty())
    else {
        return false;
    };
    let (Some(position), Some(requested), Some(resolved)) = (
        track.track_number,
        track.duration_seconds,
        candidate.duration_seconds,
    ) else {
        return false;
    };
    let placed = &meta["youtubeMusicAlbumPosition"];
    candidate.provider == "youtube"
        && !id.is_empty()
        && meta["provider"] == "youtube"
        && meta["sourceMetadataOrigin"] == "ytDlpFullInfo"
        && meta["resolvedProviderId"].as_str() == Some(id)
        && meta["identityMetadataUncertain"] != true
        && meta["isPreview"] != true
        && meta["isFullAlbum"] != true
        && !candidate
            .chapters
            .as_ref()
            .is_some_and(|chapters| !chapters.is_empty())
        && meta["youtubeGeneratedDistributor"]
            .as_str()
            .is_some_and(|distributor| !distributor.trim().is_empty())
        && meta["youtubeGeneratedAlbum"].as_str().map(norm).as_deref() == Some(album.as_str())
        && placed["album"].as_str().map(norm).as_deref() == Some(album.as_str())
        && placed["position"].as_u64() == Some(u64::from(position))
        && requested.is_finite()
        && resolved.is_finite()
        && (requested - resolved).abs() <= 2.0
}

/// Accept a candidate with the official-release proof above. The persisted
/// assessment is an Exact, recording-identifier-strength acceptance.
pub fn accept_with_official_release(
    track: &Track,
    candidate: &mut Candidate,
    rejection: super::ResolvedRejection,
    level: MatchLevel,
    evidence_store: Option<&Store>,
) -> Option<VerifiedRecordingProof> {
    if resolved_id_mismatch(candidate, &rejection) || !official_release_proof(track, &rejection) {
        return None;
    }
    let super::ResolvedRejection {
        mut resolved,
        mut assessment,
    } = rejection;
    let expected_id = resolved.id.split_once(':')?.1.to_owned();
    assessment.action = MatchAction::Accept;
    assessment.relationship = MatchRelationship::Exact;
    assessment.proof_strength = ProofStrength::RecordingIdentifier;
    let album = resolved.source_metadata.as_ref()?["youtubeGeneratedAlbum"].clone();
    let position =
        resolved.source_metadata.as_ref()?["youtubeMusicAlbumPosition"]["position"].clone();
    let metadata = resolved.source_metadata.as_mut()?;
    metadata["officialReleaseProof"] = json!({
        "album": album,
        "position": position,
        "runtimeToleranceSeconds": 2.0,
    });
    Some(finish_accepted_verification(
        track,
        candidate,
        resolved,
        &assessment,
        level,
        evidence_store,
        true,
        &expected_id,
    ))
}

fn resolved_id_mismatch(candidate: &Candidate, rejection: &super::ResolvedRejection) -> bool {
    rejection.resolved.id != candidate.id
}

fn finish_accepted_verification(
    track: &Track,
    candidate: &mut Candidate,
    mut resolved: Candidate,
    a: &MatchAssessment,
    level: MatchLevel,
    evidence_store: Option<&Store>,
    extractor: bool,
    expected_id: &str,
) -> VerifiedRecordingProof {
    let playback_only = a.playback_only
        || crate::radio_song::is_playback_lead(track)
        || caption::exercise(track, candidate)
        || caption::exercise(track, &resolved);
    if playback_only {
        crate::radio_song::mark_unverified(&mut resolved);
    }
    let metadata = resolved.source_metadata.get_or_insert_with(|| json!({}));
    if !metadata.is_object() {
        *metadata = json!({});
    }
    let artist = metadata["artist"].as_str().map(str::to_owned).or_else(|| {
        metadata["artistNames"]
            .as_array()
            .or_else(|| metadata["artists"].as_array())
            .map(|names| {
                names
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
    });
    metadata["matching"] = json!({"evaluatorVersion":VERSION,"level":level,"assessment":a,"resolvedRecording":{"title":resolved.title,"artist":artist,"version":crate::recording_identity::parse_title(&resolved.title).version,"sourceId":resolved.id}});
    // Persist observations without stream URLs, credentials or raw provider responses.
    if let Some((store, identity)) = evidence_store
        .filter(|_| !playback_only)
        .zip(recording_identity_fingerprint(track))
    {
        let record = crate::storage::MatchingEvidenceRecord {
            schema_version: 1,
            evaluator_version: VERSION.into(),
            requested_track_id: track.id.clone(),
            requested_fingerprint: identity,
            source_provider: resolved.provider.clone(),
            source_id: expected_id.into(),
            policy: level,
            relationship: a.relationship,
            evidence: json!({"matching":metadata["matching"],"title":resolved.title,"artist":metadata["artist"],"artists":metadata["artists"],"artistNames":metadata["artistNames"],"artistCount":metadata["artistCount"],"version":metadata["version"],"track":metadata["track"],"duration":resolved.duration_seconds,"isrc":metadata["isrc"],"identityMetadata":bounded_identity_metadata(metadata)}),
        };
        let _ = store.save_matching_evidence(&record);
    }
    *candidate = resolved;
    VerifiedRecordingProof {
        kind: if a
            .evidence
            .as_ref()
            .is_some_and(|evidence| evidence.topic_credit_superset)
        {
            RecordingProofKind::TopicCreditSuperset
        } else if extractor {
            RecordingProofKind::VerifiedExtractor
        } else {
            RecordingProofKind::Recording
        },
        playback_only,
    }
}

fn soundcloud_credit_details(
    track: &Track,
    resolved: &Candidate,
    assessment: &MatchAssessment,
) -> Value {
    let metadata = resolved.source_metadata.as_ref().unwrap_or(&Value::Null);
    let expected = crate::source_fallback::normalize_artist_credit(&track.artist);
    let matches = |value: &str| {
        !expected.is_empty() && crate::source_fallback::normalize_artist_credit(value) == expected
    };
    let structured_artist_matches = metadata["artist"].as_str().is_some_and(matches)
        || ["artists", "artistNames"].iter().any(|field| {
            metadata[*field].as_array().is_some_and(|artists| {
                artists
                    .iter()
                    .filter_map(|value| value.as_str())
                    .any(matches)
            })
        });
    let origin = match metadata["sourceMetadataOrigin"].as_str() {
        Some("ytDlpFullInfo") => "fullExtractor",
        Some("ytDlpCandidateMetadata") => "candidateExtractor",
        _ if metadata.is_null() => "missing",
        _ => "other",
    };
    json!({
        "creditEvidenceOrigin":origin,
        "structuredArtistMatches":structured_artist_matches,
        "uploaderMatches":resolved.uploader.as_deref().is_some_and(matches),
        "sharedDimensions":assessment.dimensions,
        "sharedAction":assessment.action,
        "proofStrength":assessment.proof_strength,
        "requestedVersion":track.version.as_deref().is_some_and(|version| !version.trim().is_empty()),
        "catalogDuration":track.duration_seconds,
        "resolvedDuration":resolved.duration_seconds,
    })
}

pub fn resolved_assessment_diagnostic_details(assessment: &MatchAssessment) -> Value {
    let evidence = assessment.evidence.as_ref();
    let count = |items: Option<usize>| items.map(|count| count.min(1_000_000));
    let incomplete_parsing_sources: &[String] = evidence
        .map(|value| value.incomplete_parsing_sources.as_slice())
        .unwrap_or(&[]);
    json!({
        "sharedAction":assessment.action,
        "sharedRelationship":assessment.relationship,
        "sharedDimensions":assessment.dimensions,
        "sharedReasons":assessment.reasons,
        "alternativeKind":assessment.alternative_kind,
        "proofStrength":assessment.proof_strength,
        "missingPerformerCount":count(evidence.map(|value| value.missing_performers.len())),
        "extraPerformerCount":count(evidence.map(|value| value.extra_performers.len())),
        "unresolvedAnnotationCount":count(evidence.map(|value| value.unresolved_annotations.len())),
        "incompleteParsingSources":incomplete_parsing_sources,
    })
}

pub fn request_fingerprint(track: &Track, level: MatchLevel) -> Option<String> {
    let evidence = json!({"requestedId":track.id,"requestedProvider":track.provider,"requestedProviderId":track.provider_id,"legacy":recording_identity_fingerprint(track)?,"identity":crate::recording_identity::RecordingIdentity::from_track(track),"album":track.album,"label":track.label});
    Some(fingerprint(&evidence.to_string(), level))
}
/// Bind every flexible permission to the resolver snapshot, so mappings from a
/// broader policy cannot be reused after the user narrows it.
pub fn request_fingerprint_with_options(
    track: &Track,
    level: MatchLevel,
    options: crate::recording_match::FlexibleMatchingOptions,
) -> Option<String> {
    let base = request_fingerprint(track, level)?;
    if level != MatchLevel::Flexible {
        return Some(base);
    }
    Some(fingerprint(
        &format!("{base}:{}", serde_json::to_string(&options).ok()?),
        level,
    ))
}
pub fn restore_evidence(
    store: &Store,
    track: &Track,
    candidate: &mut Candidate,
    level: MatchLevel,
) {
    let Some(identity) = recording_identity_fingerprint(track) else {
        return;
    };
    let Some((_, id)) = candidate.id.split_once(':') else {
        return;
    };
    let Ok(Some(record)) = store.get_matching_evidence(
        &track.id,
        &identity,
        &candidate.provider,
        id,
        VERSION,
        level,
    ) else {
        return;
    };
    let e = &record.evidence;
    if let Some(title) = e["title"].as_str() {
        candidate.title = title.into();
    }
    candidate.duration_seconds = e["duration"].as_f64().or(candidate.duration_seconds);
    let metadata = candidate.source_metadata.get_or_insert_with(|| json!({}));
    if !metadata.is_object() {
        *metadata = json!({});
    }
    if let Some(identity_metadata) = e["identityMetadata"].as_object() {
        for (field, value) in identity_metadata {
            metadata[field] = value.clone();
        }
    }
    for field in [
        "artist",
        "artists",
        "artistNames",
        "artistCount",
        "version",
        "track",
        "isrc",
        "matching",
    ] {
        if !e[field].is_null() {
            metadata[field] = e[field].clone();
        }
    }
}

/// Preserve only the small, structured fields the evaluator needs to reproduce
/// a fresh decision. Raw provider payloads, URLs, credentials and large text
/// blobs never enter this record.
fn bounded_identity_metadata(metadata: &Value) -> Value {
    let mut result = serde_json::Map::new();
    for field in [
        "provider",
        "artist",
        "artists",
        "artistNames",
        "artistCount",
        "channel",
        "channelId",
        "channelIsVerified",
        "performerCreditsComplete",
        "catalog",
        "catalogTitle",
        "catalogArtist",
        "descriptionCreditLine",
        "duration",
        "isPreview",
        "isrc",
        "identityMetadataUncertain",
        "label",
        "mix",
        "playbackMusicCatalogCandidate",
        "recordingId",
        "resolvedProviderId",
        "sourceMetadataOrigin",
        "title",
        "track",
        "trackId",
        "version",
        "workId",
        "performanceVersion",
        "performanceEvidence",
        "artistCreditSource",
        "catalogAlbum",
        "catalogRequestedAlbum",
        "catalogDurationSeconds",
        "catalogRequestedDurationSeconds",
        "albumBrowseId",
        "reportedSourceArtists",
        "unclassifiedSourceArtistCredits",
        "catalogArtistCredits",
        "youtubeGeneratedDistributor",
        "youtubeGeneratedArtistCredits",
        "youtubeGeneratedAlbum",
        "youtubeGeneratedComposer",
        "youtubeDescriptionRosterLines",
        "youtubeDescriptionNamesOtherPerformance",
    ] {
        let Some(value) = metadata.get(field) else {
            continue;
        };
        if field == "catalogArtistCredits" {
            let rows = value
                .as_array()
                .filter(|rows| !rows.is_empty() && rows.len() <= 32)
                .and_then(|rows| {
                    rows.iter()
                        .map(|row| {
                            let name = row["name"].as_str().map(str::trim).filter(|v| {
                                !v.is_empty()
                                    && v.chars().count() <= 256
                                    && !v.chars().any(char::is_control)
                            })?;
                            let id = row["providerId"].as_str().filter(|v| {
                                v.starts_with("UC")
                                    && v.len() == 24
                                    && v.bytes().all(|b| {
                                        b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')
                                    })
                            })?;
                            Some(json!({"name":name,"providerId":id}))
                        })
                        .collect::<Option<Vec<_>>>()
                });
            if let Some(rows) = rows {
                result.insert(field.to_owned(), json!(rows));
            }
            continue;
        }
        if field == "youtubeGeneratedArtistCredits" {
            if value.as_array().is_some_and(|credits| {
                !credits.is_empty()
                    && credits.len() <= 32
                    && credits.iter().all(|credit| {
                        credit.as_str().is_some_and(|name| {
                            !name.trim().is_empty()
                                && name.chars().count() <= 256
                                && !name.chars().any(char::is_control)
                        })
                    })
            }) {
                result.insert(field.to_owned(), value.clone());
            }
            continue;
        }
        if field == "youtubeGeneratedDistributor"
            && value
                .as_str()
                .is_none_or(|name| name.trim().is_empty() || name.chars().count() > 256)
        {
            continue;
        }
        let bounded = match value {
            Value::String(text)
                if text.chars().count() <= 1024 && !text.chars().any(char::is_control) =>
            {
                Some(value.clone())
            }
            Value::Array(values) if values.len() <= 32 => {
                let items = values
                    .iter()
                    .filter(|item| {
                        item.as_str().is_some_and(|text| {
                            text.chars().count() <= 256 && !text.chars().any(char::is_control)
                        })
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                Some(Value::Array(items))
            }
            Value::Bool(_) | Value::Number(_) => Some(value.clone()),
            _ => None,
        };
        if let Some(value) = bounded {
            result.insert(field.to_owned(), value);
        }
    }
    Value::Object(result)
}
pub fn cached_direct_allowed(
    store: &Store,
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    options: crate::recording_match::FlexibleMatchingOptions,
) -> bool {
    if caption::exercise(track, candidate) || crate::radio_song::is_playback_only(candidate) {
        return false;
    }
    if !crate::youtube_recording_metadata::catalog_context_matches_request(
        track,
        candidate.source_metadata.as_ref().unwrap_or(&Value::Null),
    ) {
        return false;
    }
    let Some(m) = candidate
        .source_metadata
        .as_ref()
        .and_then(|m| m.get("matching"))
    else {
        return false;
    };
    if m["evaluatorVersion"] != VERSION || m["level"] != json!(level) {
        return false;
    }
    if let Some((projected, credits)) =
        spotify_numbered_movement_caption(track, candidate, MatchStage::Resolved)
    {
        let mut context =
            crate::recording_match_context::AssessmentContext::with_flexible_options(options)
                .with_primary_credit_override(credits);
        let assessment = crate::recording_match_context::assess_with_aliases_and_context(
            store,
            track,
            &projected,
            level,
            MatchStage::Resolved,
            &[],
            &[],
            None,
            &[],
            &mut context,
        );
        return assessment.action == MatchAction::Accept
            && assessment.relationship != MatchRelationship::Alternative;
    }
    let a = assessment_with_options(
        store,
        track,
        &[],
        &[],
        None,
        candidate,
        level,
        MatchStage::Resolved,
        options,
    );
    // A source found by name only is never remembered, so no saved mapping may rest on it.
    (a.action == MatchAction::Accept
        && a.relationship != MatchRelationship::Alternative
        && !a.playback_only)
        || (m["assessment"]["proofStrength"] == "audioFingerprint"
            && cached_exact_fingerprint_allows_direct(store, track, candidate, &a))
}

/// An independently confirmed MusicBrainz ID can carry a verified locator
/// past the same incomplete credits that required a fingerprint on first
/// play. The caller still checks the fresh video, channel, title and runtime
/// against the persisted source anchors before opening the stream.
fn cached_exact_fingerprint_allows_direct(
    store: &Store,
    track: &Track,
    candidate: &Candidate,
    assessment: &MatchAssessment,
) -> bool {
    if candidate.provider != "youtube"
        || !crate::acoustid_verification::metadata_only_blockers(assessment)
    {
        return false;
    }
    let Some(expected) = crate::acoustid_verification::ExpectedRecording::from_track(track)
        .and_then(|identity| identity.recording_id)
    else {
        return false;
    };
    matches!(
        crate::acoustid_verification::cached_verdict(store, track, candidate),
        Some(crate::acoustid_verification::Verdict::Confirmed { recording_id, .. })
            if recording_id == expected
    )
}

#[cfg(test)]
mod tests {
    mod caption_tests {
        use super::*;

        fn upload(title: &str, channel: &str, seconds: f64) -> Value {
            json!({
                "id":"abcdefghijk", "title":title, "channel":channel, "uploader":channel,
                "duration":seconds, "webpage_url":"https://www.youtube.com/watch?v=abcdefghijk"
            })
        }

        fn resolve(
            store: &Store,
            song: &Track,
            flat: &Candidate,
            info: &Value,
            level: MatchLevel,
        ) -> Option<Candidate> {
            let fresh = acquisition::extractor_identity_fields(flat, info);
            let mut extracted = audio("", Value::Null);
            extracted.duration_seconds = fresh.duration_seconds;
            extracted.source_metadata = fresh.source_metadata;
            extracted.resolved_title = fresh.resolved_title;
            extracted.resolved_provider_id = fresh.resolved_provider_id;
            let mut row = flat.clone();
            verify_with_discogs_credit_variant_and_options(
                song,
                &[],
                &[],
                None,
                &mut row,
                &extracted,
                true,
                level,
                store,
                None,
                Default::default(),
            )?;
            Some(row)
        }

        fn bilingual_fixture() -> (Track, Value) {
            let song = Track {
                id: "deezer:101".into(),
                provider: "deezer".into(),
                provider_id: "101".into(),
                artist: "Le Choeur des Enfants du Theatre de Nantes".into(),
                title: "The Lanterns of the Harbor".into(),
                duration_seconds: Some(153.),
                recording_date: Some("1978".into()),
                // A later compilation date does not identify a different recording.
                release_date: Some("2012-03-01".into()),
                ..Track::default()
            };
            let info = upload(
                "Les lampes du port: Le Chœur des Enfants du Théâtre Nantes, 1978 (Lanterns of the Harbor)",
                "Archive",
                152.,
            );
            (song, info)
        }

        #[test]
        fn bilingual_caption_is_inspected_then_requires_independent_fresh_evidence() {
            let (_dir, store) = store();
            let (song, info) = bilingual_fixture();
            let mut flat = acquisition::flat_search_candidate(&info, "youtube");
            let trace = SourceTrace::new(None, None, None);
            let level = MatchLevel::Balanced;
            let (gate, diagnostic) = evaluate_with_diagnostics_trace_and_options(
                &song,
                &[],
                &[],
                None,
                &flat,
                level,
                &store,
                Default::default(),
                &trace,
            );
            assert_eq!(
                gate.path,
                CandidateGatePath::PolicyInspect,
                "{diagnostic:?}"
            );
            assert!(trace.play_anyway_candidate().is_none());
            let fresh = acquisition::extractor_identity_fields(&flat, &info);
            let mut extracted = audio("", Value::Null);
            extracted.duration_seconds = fresh.duration_seconds;
            extracted.source_metadata = fresh.source_metadata;
            extracted.resolved_title = fresh.resolved_title;
            extracted.resolved_provider_id = fresh.resolved_provider_id;
            assert!(verify_with_discogs_credit_variant_and_options_traced(
                &song,
                &[],
                &[],
                None,
                &mut flat,
                &extracted,
                true,
                level,
                &store,
                None,
                Default::default(),
                Some(&trace)
            )
            .is_none());
            let review = trace.play_anyway_candidate().expect("reviewable caption");
            assert_eq!(review.resolved.title, flat.title);
            assert_eq!(review.assessment.action, MatchAction::Inspect);
            assert!(review.assessment.playback_only);

            // Independent album neighbors can explain an ambiguous title,
            // but not a contradiction returned by the extractor.
            assert!(album_extraction_matches(
                &store,
                &song,
                &flat,
                Some(&review.resolved)
            ));
            let mut wrong = review.resolved.clone();
            wrong.source_metadata.as_mut().unwrap()["version"] = json!("Live");
            assert!(!album_extraction_matches(
                &store,
                &song,
                &flat,
                Some(&wrong)
            ));
            let mut wrong = review.resolved.clone();
            wrong.title.push_str(" (Cover)");
            assert!(!album_extraction_matches(
                &store,
                &song,
                &flat,
                Some(&wrong)
            ));

            let mut full = info.clone();
            full["track"] = json!(song.title);
            let found =
                resolve(&store, &song, &flat, &full, level).expect("separate extractor title");
            assert_eq!(found.title, flat.title);
            assert!(crate::radio_song::is_playback_only(&found));
            assert_ne!(
                crate::download_verification::assess_with_saved_matching_settings(
                    &store, &song, &found
                )
                .unwrap()
                .action,
                MatchAction::Accept
            );
            assert!(resolve(&store, &song, &flat, &full, MatchLevel::Exact).is_none());

            let mut identified = song;
            identified.isrc = Some("USABC7800001".into());
            let mut full = info.clone();
            full["isrc"] = json!("USABC7800001");
            let with_code = acquisition::flat_search_candidate(&full, "youtube");
            assert!(resolve(&store, &identified, &with_code, &full, level).is_some());
            // The matching search identifier vanishes at extraction.
            assert!(resolve(&store, &identified, &with_code, &info, level).is_none());
        }

        #[test]
        fn bilingual_public_title_through_flat_and_extractor_fields() {
            let (_dir, store) = store();
            let (mut song, _) = bilingual_fixture();
            song.title = "The Windmills Of Your Mind".into();
            song.artist = "La Chorale Des Enfants de l'Opera de Paris".into();
            song.recording_date = None;
            let mut info = upload(
                "Les Moulins de mon Cœur: La Chorale Des Enfants de l'Opera Paris, 1970 (Windmills of Your Mind)",
                "Archive", 152.,
            );
            let flat = acquisition::flat_search_candidate(&info, "youtube");
            let level = MatchLevel::Balanced;
            let (gate, diagnostic) =
                evaluate_with_diagnostics(&song, &[], &[], None, &flat, level, &store);
            assert_eq!(
                gate.path,
                CandidateGatePath::PolicyInspect,
                "{diagnostic:?}"
            );
            assert!(resolve(&store, &song, &flat, &info, level).is_none());
            info["track"] = json!(song.title);
            assert!(resolve(&store, &song, &flat, &info, level).is_some());
        }

        #[test]
        fn bilingual_caption_never_overrides_performer_version_or_extractor_conflicts() {
            let (_dir, store) = store();
            let (mut song, mut full) = bilingual_fixture();
            song.isrc = Some("USABC7800001".into());
            let flat = acquisition::flat_search_candidate(&full, "youtube");
            full["track"] = json!(song.title);
            for level in [MatchLevel::Balanced, MatchLevel::Flexible] {
                let rejects = |changed: &Value| {
                    assert!(
                        resolve(&store, &song, &flat, changed, level).is_none(),
                        "{level:?}: {changed}"
                    );
                };
                for (field, value) in [
                    ("id", json!("bbbbbbbbbbb")),
                    ("track", json!("Some Other Song")),
                    ("artist", json!("Other Ensemble")),
                    ("artists", json!([song.artist, "New Soloist"])),
                    ("isrc", json!("USABC7800002")),
                    ("mix", json!("Radio Edit")),
                    ("duration", Value::Null),
                    ("duration", json!(150.)),
                    ("isPreview", json!(true)),
                    ("was_live", json!(true)),
                    ("channel", json!("Namesake - Topic")),
                ] {
                    let mut changed = full.clone();
                    changed[field] = value;
                    rejects(&changed);
                }
                for (before, after) in [
                    ("Nantes", "Nancy"),
                    ("Nantes", "Nantes Junior"),
                    ("Enfants du Théâtre", "Théâtre du Enfants"),
                    ("Enfants", "Parents"),
                    ("Chœur", "C H"),
                    ("1978", "1979"),
                    ("Lanterns of the Harbor", "Lanterns"),
                    ("Les lampes", "Suite II"),
                    ("Les lampes", "Suite 2"),
                    ("Les lampes", "Advertisement"),
                    ("Les lampes", "Live"),
                    ("Les lampes", "Remix"),
                    ("Les lampes", "Instrumental"),
                ] {
                    let mut changed = full.clone();
                    changed["title"] = json!(flat.title.replace(before, after));
                    rejects(&changed);
                }
                let mut misleading = full.clone();
                misleading["title"] = json!(flat
                    .title
                    .replace("Les lampes du port", "Another Song Entirely"));
                misleading["track"] = Value::Null;
                rejects(&misleading);
                let mut missing = song.clone();
                missing.duration_seconds = None;
                assert!(resolve(&store, &missing, &flat, &full, level).is_none());
            }
        }

        #[test]
        fn youtube_caption_search_and_fresh_extraction() {
            let (_dir, store) = store();
            for (id, title, artist, wanted, caption, channel, actual) in [
                (
                    "3624936022",
                    "انت عمري",
                    "Umm Kulthum",
                    3551.,
                    "انت عمري",
                    "Om Kolthoum - Topic",
                    3552.,
                ),
                (
                    "1101967232",
                    "Nassam Aleina El Hawa",
                    "Fairuz",
                    229.,
                    "Fairuz / Nassam Alayna el Hawa",
                    "ferfecirkara",
                    229.,
                ),
                (
                    "1584126722",
                    "Ana Wa Laila",
                    "Kadim Al Sahir",
                    808.,
                    "Kadim Al Saher Ana Wa Laila كاظم الساهر - انا وليلى",
                    "Fawaz Alhassani",
                    808.,
                ),
                (
                    "78459307",
                    "הפרח בגני",
                    "Zohar Argov",
                    220.,
                    "זוהר ארגוב הפרח בגני",
                    "Zoharargovofficial",
                    219.,
                ),
                (
                    "3488801021",
                    "ความเชื่อ (feat. แอ๊ด คาราบาว)",
                    "Bodyslam",
                    297.,
                    "ความเชื่อ",
                    "bodyslam",
                    298.,
                ),
                (
                    "2914900221",
                    "เหงา เหงา (Insomnia)",
                    "Ink Waruntorn",
                    292.,
                    "Ngao Ngao (Insomnia)",
                    "INK WARUNTORN",
                    293.,
                ),
                (
                    "3489034801",
                    "สบาย สบาย",
                    "เบิร์ด ธงไชย",
                    219.,
                    "สบาย สบาย -​ เบิร์ด ธงไชย อัลบั้ม สบาย สบาย [Official Audio]",
                    "Bird Thongchai",
                    220.,
                ),
                (
                    "62528193",
                    "ส้มตำ",
                    "พุ่มพวง ดวงจันทร์ ( ท็อปไลน์ )",
                    212.,
                    "ส้มตำ - พุ่มพวง ดวงจันทร์ [OFFICIAL Audio]",
                    "Topline Digital Network",
                    213.,
                ),
            ] {
                let mut song = Track {
                    id: format!("deezer:{id}"),
                    provider: "deezer".into(),
                    provider_id: id.into(),
                    artist: artist.into(),
                    title: title.into(),
                    duration_seconds: Some(wanted),
                    ..Track::default()
                };
                let mut info = upload(caption, channel, actual);
                let rejected = |song: &Track, changed: &Value| {
                    let flat = acquisition::flat_search_candidate(changed, "youtube");
                    for level in [MatchLevel::Balanced, MatchLevel::Flexible] {
                        let (gate, diagnostic) =
                            evaluate_with_diagnostics(song, &[], &[], None, &flat, level, &store);
                        assert!(!gate.accepted(), "{changed}: {diagnostic:?}");
                        assert!(
                            resolve(&store, song, &flat, changed, level).is_none(),
                            "{changed}"
                        );
                    }
                };
                if artist == "Zohar Argov" {
                    rejected(&song, &info);
                    crate::native_names::remember_for_test(&store, &song, &[], &["זוהר ארגוב"]);
                    for prefix in ["קאבר", "הופעה", "קריוקי", "אמן אחר"] {
                        rejected(
                            &song,
                            &upload(&format!("{prefix} {title}"), channel, actual),
                        );
                    }
                }
                if artist == "Ink Waruntorn" {
                    rejected(&song, &info);
                    rejected(&song, &upload("Different Song (Insomnia)", channel, actual));
                    song.isrc = Some("USABC2600001".into());
                    info["isrc"] = json!("USABC2600001");
                    let flat = acquisition::flat_search_candidate(&info, "youtube");
                    let missing = upload(caption, channel, actual);
                    assert!(
                        resolve(&store, &song, &flat, &missing, MatchLevel::Balanced).is_none()
                    );
                    let mut numbered = info.clone();
                    numbered["title"] = json!("Ngao Ngao 2 (Insomnia)");
                    rejected(&song, &numbered);
                }
                if artist == "Kadim Al Sahir" {
                    for marker in ["كوفر", "حفلة", "كاريوكي"] {
                        rejected(
                            &song,
                            &upload(
                                &caption.replace(" - ", &format!(" {marker} - ")),
                                channel,
                                actual,
                            ),
                        );
                    }
                }
                if artist == "เบิร์ด ธงไชย" {
                    for marker in ["คัฟเวอร์", "สด", "คาราโอเกะ"]
                    {
                        rejected(
                            &song,
                            &upload(&caption.replace("อัลบั้ม", marker), channel, actual),
                        );
                    }
                }
                let flat = acquisition::flat_search_candidate(&info, "youtube");
                let level = MatchLevel::Balanced;
                let (gate, diagnostic) =
                    evaluate_with_diagnostics(&song, &[], &[], None, &flat, level, &store);
                assert!(gate.accepted(), "{title}: {diagnostic:?}");
                let found = resolve(&store, &song, &flat, &info, level)
                    .unwrap_or_else(|| panic!("{title}"));
                assert_eq!(found.title, caption);
                if artist == "Zohar Argov" || artist == "Ink Waruntorn" {
                    let changed = if artist == "Zohar Argov" {
                        upload("קאבר הפרח בגני", channel, actual)
                    } else {
                        upload("Different Song (Insomnia)", channel, actual)
                    };
                    for level in [MatchLevel::Balanced, MatchLevel::Flexible] {
                        assert!(evaluate(&song, &[], &[], None, &flat, level, &store).accepted());
                        assert!(resolve(&store, &song, &flat, &info, level).is_some());
                        assert!(resolve(&store, &song, &flat, &changed, level).is_none());
                    }
                }
                for suffix in ["Cover", "Live", "Karaoke", "حفلة", "קריוקי", "คาราโอเกะ"]
                {
                    let changed = upload(&format!("{caption} ({suffix})"), channel, actual);
                    assert!(
                        resolve(&store, &song, &flat, &changed, level).is_none(),
                        "{title}: {suffix}"
                    );
                }
                let mut conflict = info.clone();
                conflict["artists"] = json!(["Somebody Else"]);
                assert!(
                    resolve(&store, &song, &flat, &conflict, level).is_none(),
                    "{title}"
                );
                let other = upload(caption, channel, wanted + 3.);
                assert!(
                    resolve(&store, &song, &flat, &other, level).is_none(),
                    "{title}"
                );
                if title.contains("feat.") || title.contains("Insomnia") {
                    let other = upload(caption, "Unrelated singer", actual);
                    assert!(
                        resolve(&store, &song, &flat, &other, level).is_none(),
                        "{title}"
                    );
                    let queries = acquisition::playback_search_queries(&song, None);
                    assert!(
                        queries
                            .iter()
                            .any(|q| q.contains(if title.contains("feat.") {
                                "ความเชื่อ"
                            } else {
                                "Insomnia"
                            }) && !q.contains('(')),
                        "{queries:?}"
                    );
                }
            }
        }

        #[test]
        fn exercise_is_last_and_never_saved_even_when_the_caption_matches() {
            let (_dir, store) = store();
            let song = Track {
                title: "Tudo Bom".into(),
                artist: "Static & Ben El Tavori".into(),
                duration_seconds: Some(189.),
                ..request()
            };
            let class = upload(
                "TUDO BOM (Funk, Pop, Samba y Belly Dance)- Static & Ben El Tavori  /ZUMBA con MELISSA DA CRUZ",
                "GIRONA DANCE",
                187.,
            );
            let flat = acquisition::flat_search_candidate(&class, "youtube");
            let level = MatchLevel::Flexible;
            let gate = |row: &Candidate| evaluate(&song, &[], &[], None, row, level, &store);
            assert!(gate(&flat).accepted());
            let found = resolve(&store, &song, &flat, &class, level).unwrap();
            assert!(crate::radio_song::is_playback_only(&found));
            assert!(!cached_direct_allowed(
                &store,
                &song,
                &found,
                level,
                Default::default()
            ));
            let official = upload(
                "Static & Ben El Tavori - Tudo Bom",
                "Static & Ben El Tavori",
                200.,
            );
            let row = acquisition::flat_search_candidate(&official, "youtube");
            assert!(gate(&row).accepted());
            assert!(
                priority(&song, &row, gate(&row), level)
                    < priority(&song, &flat, gate(&flat), level)
            );
            assert!(resolve(&store, &song, &row, &official, level).is_some());
            assert!(resolve(&store, &song, &row, &official, MatchLevel::Balanced).is_none());
            let other_release = Track {
                duration_seconds: Some(201.),
                ..song.clone()
            };
            assert!(resolve(
                &store,
                &other_release,
                &row,
                &official,
                MatchLevel::Balanced
            )
            .is_some());
            for marker in ["Zumba", "dance class", "workout", "choreography"] {
                let mut info = class.clone();
                info["title"] = json!(class["title"].as_str().unwrap().replace("ZUMBA", marker));
                let exercise = acquisition::flat_search_candidate(&info, "youtube");
                assert!(gate(&exercise).accepted(), "{marker}");
                let found = resolve(&store, &song, &exercise, &info, level).unwrap();
                assert!(crate::radio_song::is_playback_only(&found), "{marker}");
                assert!(
                    priority(&song, &row, gate(&row), level)
                        < priority(&song, &exercise, gate(&exercise), level)
                );
            }
        }
    }
    use super::*;

    #[test]
    fn cached_fingerprint_fast_path_requires_exact_recording_without_conflicting_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&dir.path().join("library.db")).unwrap();
        let recording_id = "00000000-0000-4000-8000-000000000001";
        let other_id = "00000000-0000-4000-8000-000000000002";
        let track = Track {
            provider: "musicbrainz".into(),
            provider_id: recording_id.into(),
            title: "Song".into(),
            artist: "Artist".into(),
            ..Track::default()
        };
        let candidate = Candidate {
            id: "youtube:abcdefghijk".into(),
            provider: "youtube".into(),
            ..Candidate::default()
        };
        let mut assessment = MatchAssessment {
            relationship: MatchRelationship::Unresolved,
            action: MatchAction::Inspect,
            alternative_kind: None,
            reasons: vec![],
            dimensions: recording_match::MatchDimensions {
                title: Comparison::Agree,
                artists: Comparison::Unknown,
                guests: Comparison::Unknown,
                version: Comparison::Unknown,
                runtime: Comparison::Agree,
                isrc: Comparison::Unknown,
                work: Comparison::Unknown,
            },
            proof_strength: ProofStrength::MetadataOnly,
            evidence: None,
            playback_only: false,
        };
        let save = |observed_id| {
            store.set_retained_acoustid_verification(
                &format!("{}|mbid:{recording_id}", candidate.id),
                &json!({"verdict":{"verdict":"confirmed","recordingId":observed_id,"score":0.97}}),
            ).unwrap();
        };
        assert!(!cached_exact_fingerprint_allows_direct(
            &store,
            &track,
            &candidate,
            &assessment
        ));
        save(other_id);
        assert!(!cached_exact_fingerprint_allows_direct(
            &store,
            &track,
            &candidate,
            &assessment
        ));
        save(recording_id);
        assert!(cached_exact_fingerprint_allows_direct(
            &store,
            &track,
            &candidate,
            &assessment
        ));
        assessment.dimensions.version = Comparison::Conflict;
        assert!(!cached_exact_fingerprint_allows_direct(
            &store,
            &track,
            &candidate,
            &assessment
        ));
    }

    #[tokio::test]
    async fn verified_musicbrainz_disc_uses_fresh_extracted_movement_and_roster() {
        let track = crate::musicbrainz_apple_disc::tests::prepared_bach_recording().await;
        let (_directory, store) = store();
        let mut trace = super::super::SourceTrace::new(None, None, None);
        trace.classical_disc_track = Some(std::sync::Arc::new(track.clone()));
        let caption = "J.S. Bach: Brandenburg Concerto No. 3 in G Major, BWV 1048: I. [Allegro]";
        let album = "Bach: Brandenburg Concertos";
        let mut metadata = json!({
            "id":"3g0c278B51I", "url":"https://rr1.googlevideo.com/videoplayback",
            "title":caption, "track":caption, "album":album,
            "channel":"Gewandhausorchester - Topic", "channel_id":"UCmAe1tC-pWPfoed0eDMbD8w",
            "artists":["Gewandhausorchester","Riccardo Chailly"],
            "artist":"Gewandhausorchester, Riccardo Chailly",
            "duration":342, "release_date":"20100101",
            "acodec":"mp4a.40.2", "vcodec":"none", "protocol":"https", "ext":"m4a",
            "description":format!("Provided to YouTube by Universal Music Group\n\n{caption} · Gewandhausorchester · Riccardo Chailly\n\n{album}\n\nReleased on: 2010-01-01\nComposer: Johann Sebastian Bach\n\nAuto-generated by YouTube."),
        });
        let candidate = Candidate {
            provider: "youtube".into(),
            id: "youtube:3g0c278B51I".into(),
            url: "https://www.youtube.com/watch?v=3g0c278B51I".into(),
            title: caption.into(),
            duration_seconds: Some(342.0),
            ..Candidate::default()
        };
        let verifies = |metadata: &Value, trace: Option<&super::super::SourceTrace>| {
            let mut candidate = candidate.clone();
            let audio = acquisition::preview_audio_from_metadata(&candidate, metadata).unwrap();
            verify_with_discogs_credit_variant_and_options_traced(
                &track,
                &[],
                &[],
                None,
                &mut candidate,
                &audio,
                true,
                MatchLevel::Balanced,
                &store,
                None,
                crate::recording_match::FlexibleMatchingOptions::default(),
                trace,
            )
            .is_some()
        };
        assert!(verifies(&metadata, Some(&trace)));
        assert!(!verifies(&metadata, None));
        metadata["release_date"] = json!("20110101");
        assert!(!verifies(&metadata, Some(&trace)));
        metadata["release_date"] = json!("20100101");
        metadata["artists"][1] = json!("A different conductor");
        assert!(!verifies(&metadata, Some(&trace)));
    }

    #[test]
    fn spotify_numbered_movement_checks_topic_composer_against_linked_catalog() {
        let title = "Brandenburg Concerto No. 3 in G Major, BWV 1048: I. [Allegro]";
        let caption = format!("J.S. Bach: {title}");
        let album = "Bach: Brandenburg Concertos";
        let composer = "Johann Sebastian Bach";
        let performers = ["Gewandhausorchester", "Riccardo Chailly"];
        let artist = format!("{composer}, {}", performers.join(", "));
        let channel = "UCmAe1tC-pWPfoed0eDMbD8w";
        let names = [composer, performers[0], performers[1]];
        let mut track = crate::spotify_catalog_identity_fixtures::two_performer_track();
        let refs = names.iter().zip(['a', 'b', 'd']).map(|(name, id)| {
            json!({"provider":"spotify", "id":id.to_string().repeat(22), "name":name})
        }).collect::<Vec<_>>();
        track.title = title.into();
        track.album = Some(album.into());
        track.artist = artist.clone();
        track.duration_seconds = Some(341.533);
        track.provenance["catalog"]["artists"] = json!(refs);
        track.provenance["catalog"]["artistCount"] = json!(3);
        track.provenance["remoteCatalog"] = json!({
            "trackId":track.provider_id, "title":title, "artist":artist, "album":album,
            "durationSeconds":341.533, "artistCount":3, "artistRefs":refs,
        });
        let candidate = Candidate {
            id: "youtube:3g0c278B51I".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=3g0c278B51I".into(),
            title: caption.clone(),
            duration_seconds: Some(342.0),
            source_metadata: Some(json!({
                "provider":"youtube", "playbackMusicCatalogCandidate":true,
                "catalogTitle":caption, "catalogArtist":names.join(", "),
                "catalogRequestedAlbum":album, "catalogAlbum":album,
                "catalogDurationSeconds":342.0, "catalogRequestedDurationSeconds":341.533,
                "albumBrowseId":"MPREb_dd1WR5dUqby",
                "catalogArtistCredits":[
                    {"name":composer,"providerId":"UCFtSXTlIMFFkyJbHO3V5b7A"},
                    {"name":performers[0],"providerId":channel},
                    {"name":performers[1],"providerId":"UCaDCwnYtao84O92Hu51kKUQ"}
                ],
            })),
            ..Candidate::default()
        };
        let info = json!({
            "id":"3g0c278B51I", "title":caption, "track":caption, "album":album,
            "duration":342.0, "artists":performers, "channel":"Gewandhausorchester - Topic",
            "channel_id":channel,
            "description":format!("Provided to YouTube by Distributor\n\n{caption} · {}\n\n{album}\n\nComposer: {composer}\n\nAuto-generated by YouTube.", performers.join(" · ")),
            "url":"https://media.googlevideo.com/audio", "acodec":"mp4a.40.2",
            "vcodec":"none", "ext":"m4a", "protocol":"https", "format_id":"140",
        });
        let directory = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&directory.path().join("library.db")).unwrap();
        let trace = super::super::SourceTrace::new(None, None, None);
        let settings = crate::recording_match::FlexibleMatchingOptions::default();
        assert!(crate::youtube_recording_metadata::preferred_album_locator(
            &track, &candidate
        ));
        let mut wrong_edition = candidate.clone();
        wrong_edition.source_metadata.as_mut().unwrap()["catalogAlbum"] = json!("Other album");
        assert!(!crate::youtube_recording_metadata::preferred_album_locator(
            &track,
            &wrong_edition
        ));
        assert!(evaluate_with_trace_and_options(
            &track,
            &[],
            &[],
            None,
            &candidate,
            MatchLevel::Balanced,
            &store,
            settings.clone(),
            &trace
        )
        .accepted());
        let verifies = |mut candidate: Candidate, info: &Value| {
            let audio = acquisition::preview_audio_from_metadata(&candidate, info).unwrap();
            verify_with_discogs_credit_variant_and_options_traced(
                &track,
                &[],
                &[],
                None,
                &mut candidate,
                &audio,
                true,
                MatchLevel::Balanced,
                &store,
                None,
                settings.clone(),
                Some(&trace),
            )
            .is_some()
        };
        assert!(verifies(candidate.clone(), &info));
        let mut composer_in_recording_line = info.clone();
        composer_in_recording_line["artists"] = json!([performers[0], performers[1], composer]);
        composer_in_recording_line["description"] =
            json!(info["description"].as_str().unwrap().replace(
                &format!("{caption} · {}", performers.join(" · ")),
                &format!("{caption} · {} · {composer}", performers.join(" · ")),
            ));
        assert!(verifies(candidate.clone(), &composer_in_recording_line));
        let mut truncated_display = info.clone();
        let prefix = caption.chars().take(70).collect::<String>();
        truncated_display["title"] = json!(format!("{prefix}..."));
        assert!(verifies(candidate.clone(), &truncated_display));
        truncated_display["title"] = json!(format!("Wrong performance {prefix}..."));
        assert!(!verifies(candidate.clone(), &truncated_display));
        let mut unlinked = candidate.clone();
        unlinked.source_metadata = None;
        assert!(!verifies(unlinked, &info));
        for (field, wrong) in [
            ("channel_id", json!("UC1234567890123456789012")),
            ("album", json!("Unrelated release")),
        ] {
            let mut changed = info.clone();
            changed[field] = wrong;
            assert!(!verifies(candidate.clone(), &changed), "{field}");
        }
        let mut changed = info;
        changed["description"] = json!(changed["description"].as_str().unwrap().replace(
            "Composer: Johann Sebastian Bach",
            "Composer: Carl Philipp Emanuel Bach"
        ));
        assert!(!verifies(candidate, &changed));
    }

    #[test]
    fn spotify_numbered_movement_requires_exact_extracted_edition_and_credits() {
        let title = "Symphony No. 5 in C Minor, Op. 67: I. Allegro con brio";
        let caption = format!("Beethoven: {title}");
        let album = "Beethoven: Symphonies Nos. 5 & 7";
        let names = [
            "Ludwig van Beethoven",
            "Wiener Philharmoniker",
            "Carlos Kleiber",
        ];
        let mut track = crate::spotify_catalog_identity_fixtures::two_performer_track();
        let refs = names.iter().zip(['a', 'b', 'd']).map(|(name, id)| {
            json!({"provider":"spotify", "id":id.to_string().repeat(22), "name":name})
        }).collect::<Vec<_>>();
        track.title = title.into();
        track.artist = names.join(", ");
        track.album = Some(album.into());
        track.duration_seconds = Some(441.946);
        track.provenance["catalog"]["artists"] = json!(refs);
        track.provenance["catalog"]["artistCount"] = json!(names.len());
        track.provenance["remoteCatalog"] = json!({
            "trackId":track.provider_id, "title":title, "artist":track.artist, "album":album,
            "durationSeconds":441.946, "artistCount":names.len(), "artistRefs":refs,
        });
        let mut candidate = Candidate {
            id: "youtube:Xg5gIv72-DA".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=Xg5gIv72-DA".into(),
            title: caption.clone(),
            uploader: Some("Vienna Philharmonic".into()),
            duration_seconds: Some(442.0),
            ..Candidate::default()
        };
        let directory = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&directory.path().join("library.db")).unwrap();
        let trace = super::super::SourceTrace::new(None, None, None);
        let settings = crate::recording_match::FlexibleMatchingOptions::default();
        assert!(evaluate_with_trace_and_options(
            &track,
            &[],
            &[],
            None,
            &candidate,
            MatchLevel::Balanced,
            &store,
            settings.clone(),
            &trace,
        )
        .accepted());
        assert!(
            spotify_numbered_movement_caption(&track, &candidate, MatchStage::Resolved).is_none()
        );
        let source_names = [names[1], names[2], names[0]];
        let info = json!({
            "id":"Xg5gIv72-DA", "title":caption, "track":caption, "album":album,
            "duration":442.0, "artists":source_names, "channel":"Vienna Philharmonic",
            "channel_id":"UC1234567890123456789012", "channel_is_verified":true,
            "description":format!(
                "Provided to YouTube by Universal Music Group\n\n{caption} · {}\n\n{album}\n\nAuto-generated by YouTube.",
                source_names.join(" · "),
            ),
            "url":"https://media.googlevideo.com/audio", "acodec":"mp4a.40.2",
            "vcodec":"none", "ext":"m4a", "protocol":"https", "format_id":"140",
        });
        let audio = acquisition::preview_audio_from_metadata(&candidate, &info).unwrap();
        assert_eq!(
            audio.source_metadata.as_ref().unwrap()["youtubeGeneratedAlbum"],
            album
        );
        let verifies = |candidate: &mut Candidate, audio: &acquisition::PreviewAudio| {
            verify_with_discogs_credit_variant_and_options_traced(
                &track,
                &[],
                &[],
                None,
                candidate,
                audio,
                true,
                MatchLevel::Balanced,
                &store,
                None,
                settings.clone(),
                Some(&trace),
            )
            .is_some()
        };
        assert!(verifies(&mut candidate, &audio));
        assert_eq!(candidate.title, caption);
        for (field, wrong) in [
            ("artists", json!([names[1], "Other Conductor", names[0]])),
            ("youtubeGeneratedAlbum", json!("An unrelated anthology")),
            ("youtubeGeneratedArtistCredits", Value::Null),
            ("artistCount", json!(2)),
            ("sourceMetadataOrigin", json!("search")),
        ] {
            let mut wrong_audio = audio.clone();
            wrong_audio.source_metadata.as_mut().unwrap()[field] = wrong;
            assert!(!verifies(&mut candidate.clone(), &wrong_audio), "{field}");
        }
        let mut changed_info = info;
        changed_info["album"] = json!("An unrelated anthology");
        let changed_audio =
            acquisition::preview_audio_from_metadata(&candidate, &changed_info).unwrap();
        assert!(!verifies(&mut candidate.clone(), &changed_audio));
        let mut wrong_audio = audio;
        wrong_audio.resolved_title =
            Some("Beethoven: Symphony No. 5 in C Minor, Op. 67: II. Andante con moto".into());
        assert!(!verifies(&mut candidate, &wrong_audio));
    }

    #[test]
    fn cached_identity_preserves_complete_generated_distributor_credits() {
        let evidence = json!({
            "youtubeGeneratedDistributor": "MTN Muting The Noise GmbH",
            "youtubeGeneratedArtistCredits": ["Rampa", "Adam Port", "&ME", "Chuala", "Keinemusik"],
            "description": "Raw provider payload must not be retained",
        });
        let cached = bounded_identity_metadata(&evidence);
        assert_eq!(
            cached["youtubeGeneratedDistributor"],
            evidence["youtubeGeneratedDistributor"]
        );
        assert_eq!(
            cached["youtubeGeneratedArtistCredits"],
            evidence["youtubeGeneratedArtistCredits"]
        );
        assert!(cached.get("description").is_none());
        let malformed = json!({
            "youtubeGeneratedDistributor": "x".repeat(257),
            "youtubeGeneratedArtistCredits": ["Rampa", "bad\u{0000}credit", "Keinemusik"],
        });
        assert_eq!(bounded_identity_metadata(&malformed), json!({}));
    }

    #[test]
    fn verified_classical_caption_matches_only_with_the_fresh_album_and_performers() {
        let fixtures: Value = serde_json::from_str(include_str!(
            "../../../src-tauri/tests/fixtures/labeque-55-duration.json"
        ))
        .unwrap();
        let mut track = crate::artists::parse_discogs_release_tracks(
            &fixtures["discogs"],
            "38026143",
            "https://www.discogs.com/release/38026143",
            false,
            None,
        )
        .into_iter()
        .find(|track| track.provenance["trackPosition"] == "1-14")
        .unwrap();
        let proof = crate::remote_playlists::catalog_duration_proof::discogs_apple_duration_crosswalk::verify_physical_barcode_lookup(
            &track, &fixtures["discogs"], "028948489602", &fixtures["apple"],
        ).unwrap();
        track.title = proof.evidence["appleTitle"].as_str().unwrap().to_owned();
        track.duration_seconds = Some(proof.duration_seconds);
        track.provenance["playbackCatalogDurationProof"] = json!({
            "provider": "discogsAppleCompleteAlbum",
            "releaseDateClaim": "barcodeMatched",
            "evidence": proof.evidence,
        });
        let directory = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&directory.path().join("library.db")).unwrap();
        let mut trace = super::super::SourceTrace::new(None, None, None);
        trace.catalog_duration_enriched = true;
        let caption = "Falla: La vida breve - Transc. Samazeuilh / Act 2: Spanish Dance No. 1";
        let mut candidate = Candidate {
            id: "youtube:IsiiOBQHodQ".into(),
            provider: "youtube".into(),
            title: caption.into(),
            url: "https://www.youtube.com/watch?v=IsiiOBQHodQ".into(),
            uploader: Some("Katia Labèque - Topic".into()),
            duration_seconds: Some(174.0),
            permission: "unknown".into(),
            ..Candidate::default()
        };
        assert!(evaluate_with_trace_and_options(
            &track,
            &[],
            &[],
            None,
            &candidate,
            MatchLevel::Balanced,
            &store,
            crate::recording_match::FlexibleMatchingOptions::default(),
            &trace,
        )
        .accepted());
        let mut audio = acquisition::PreviewAudio {
            provider_session: None,
            url: "https://example.invalid/audio".into(),
            mime_type: "audio/mp4".into(),
            codec: None,
            bitrate_kbps: None,
            duration_seconds: Some(174.0),
            selected_format_id: None,
            selected_format_has_video: false,
            source_metadata: Some(json!({
                "provider": "youtube",
                "sourceMetadataOrigin": "ytDlpFullInfo",
                "channel": "Katia Labèque - Topic",
                "channelId": "UC1234567890123456789012",
                "track": caption,
                "artists": ["Katia Labèque", "Marielle Labèque"],
                "artistCount": 2,
                "descriptionCreditLine": format!("{caption} · Katia Labèque · Marielle Labèque"),
                "topicAlbum": "55",
                "topicReleaseDate": "2026-06-12",
                "duration": 174.0,
            })),
            resolved_title: Some(caption.into()),
            resolved_provider_id: Some("IsiiOBQHodQ".into()),
            chapters: None,
            expected_content_length: None,
            headers: vec![],
        };
        let verifies = |candidate: &mut Candidate, audio: &acquisition::PreviewAudio| {
            verify_with_discogs_credit_variant_and_options_traced(
                &track,
                &[],
                &[],
                None,
                candidate,
                audio,
                true,
                MatchLevel::Balanced,
                &store,
                None,
                crate::recording_match::FlexibleMatchingOptions::default(),
                Some(&trace),
            )
            .is_some()
        };
        assert!(verifies(&mut candidate, &audio));
        assert_eq!(candidate.title, caption);
        audio.source_metadata.as_mut().unwrap()["topicAlbum"] =
            json!("Piano Fantasy: Music For Two Pianos");
        audio.source_metadata.as_mut().unwrap()["topicReleaseDate"] = json!("2003-01-01");
        assert!(!verifies(&mut candidate, &audio));
        audio.source_metadata.as_mut().unwrap()["topicAlbum"] = json!("55");
        audio.source_metadata.as_mut().unwrap()["topicReleaseDate"] = json!("2026-06-12");
        audio.source_metadata.as_mut().unwrap()["artists"] =
            json!(["Katia Labèque", "Other Artist"]);
        assert!(!verifies(&mut candidate, &audio));
        audio.source_metadata.as_mut().unwrap()["artists"] =
            json!(["Katia Labèque", "Marielle Labèque"]);
        audio.resolved_title = Some(caption.replace("Samazeuilh", "Falla"));
        assert!(!verifies(&mut candidate, &audio));

        let mut another_track = crate::artists::parse_discogs_release_tracks(
            &fixtures["discogs"],
            "38026143",
            "https://www.discogs.com/release/38026143",
            false,
            None,
        )
        .into_iter()
        .find(|track| track.provenance["trackPosition"] == "3-3")
        .unwrap();
        let another_proof = crate::remote_playlists::catalog_duration_proof::discogs_apple_duration_crosswalk::verify_physical_barcode_lookup(
            &another_track, &fixtures["discogs"], "028948489602", &fixtures["apple"],
        ).unwrap();
        another_track.title = another_proof.evidence["appleTitle"]
            .as_str()
            .unwrap()
            .to_owned();
        another_track.duration_seconds = Some(another_proof.duration_seconds);
        another_track.provenance["playbackCatalogDurationProof"] = json!({
            "provider": "discogsAppleCompleteAlbum",
            "releaseDateClaim": "barcodeMatched",
            "evidence": another_proof.evidence,
        });
        let mut another_candidate = Candidate {
            title: "Pärt: Pari Intervallo".into(),
            duration_seconds: Some(310.0),
            source_metadata: Some(json!({
                "sourceMetadataOrigin": "ytDlpFullInfo",
                "topicAlbum": "55",
                "topicReleaseDate": "2026-06-12",
                "topicComposer": "Arvo Pärt",
                "artists": ["Katia Labèque", "Marielle Labèque", "Arvo Pärt"],
                "track": "Pärt: Pari Intervallo",
            })),
            ..candidate
        };
        let (projected, performers) = discogs_barcode_candidate_context(
            &another_track,
            &another_candidate,
            MatchStage::Resolved,
            Some(&trace),
        )
        .unwrap();
        assert_eq!(projected.title, "Pari Intervallo");
        assert_eq!(performers, ["Katia Labèque", "Marielle Labèque"]);
        assert_eq!(
            projected.source_metadata.unwrap()["artists"],
            json!(performers)
        );
        another_candidate.source_metadata.as_mut().unwrap()["topicComposer"] = Value::Null;
        assert!(discogs_barcode_candidate_context(
            &another_track,
            &another_candidate,
            MatchStage::Resolved,
            Some(&trace),
        )
        .is_none());
    }

    #[test]
    fn flexible_fingerprint_includes_each_permission_and_version() {
        let track = Track {
            id: "spotify:song".into(),
            provider: "spotify".into(),
            provider_id: "song".into(),
            title: "Song".into(),
            artist: "Artist".into(),
            ..Track::default()
        };
        let base = crate::recording_match::FlexibleMatchingOptions::default();
        let original =
            request_fingerprint_with_options(&track, MatchLevel::Flexible, base).unwrap();
        let variants = [
            crate::recording_match::FlexibleMatchingOptions { version: 2, ..base },
            crate::recording_match::FlexibleMatchingOptions {
                allow_unknown_length: !base.allow_unknown_length,
                ..base
            },
            crate::recording_match::FlexibleMatchingOptions {
                allow_other_releases: !base.allow_other_releases,
                ..base
            },
            crate::recording_match::FlexibleMatchingOptions {
                allow_other_performances: !base.allow_other_performances,
                ..base
            },
            crate::recording_match::FlexibleMatchingOptions {
                allow_other_mixes: !base.allow_other_mixes,
                ..base
            },
            crate::recording_match::FlexibleMatchingOptions {
                allow_other_artists: !base.allow_other_artists,
                ..base
            },
            crate::recording_match::FlexibleMatchingOptions {
                allow_different_lengths: !base.allow_different_lengths,
                ..base
            },
            crate::recording_match::FlexibleMatchingOptions {
                max_shorter_by_seconds: base.max_shorter_by_seconds + 1,
                ..base
            },
            crate::recording_match::FlexibleMatchingOptions {
                max_longer_by_seconds: base.max_longer_by_seconds + 1,
                ..base
            },
        ];
        for variant in variants {
            assert_ne!(
                request_fingerprint_with_options(&track, MatchLevel::Flexible, variant).unwrap(),
                original
            );
        }
        assert_eq!(
            request_fingerprint_with_options(&track, MatchLevel::Exact, base),
            request_fingerprint(&track, MatchLevel::Exact)
        );
    }
    #[test]
    fn official_album_locator_precedes_caption_only_recording_without_bypassing_verification() {
        let f: Value = serde_json::from_str(include_str!(
            "../../../src-tauri/tests/fixtures/macha-official-source-selection.json"
        ))
        .unwrap();
        let request: Track = serde_json::from_value(f["request"].clone()).unwrap();
        let row = &f["catalogItem"];
        let catalog = Candidate {
            id: format!("youtube:{}", row["id"].as_str().unwrap()),
            provider: "youtube".into(),
            title: row["title"].as_str().unwrap().into(),
            duration_seconds: row["durationSeconds"].as_f64(),
            source_metadata: Some(
                json!({"provider":"youtube","playbackMusicCatalogCandidate":true,"catalogTitle":row["title"],"catalogArtist":row["artist"],"catalogArtistCredits":row["artistCredits"],"catalogAlbum":row["album"],"albumBrowseId":row["albumBrowseId"],"catalogDurationSeconds":row["durationSeconds"],"catalogRequestedAlbum":request.album,"catalogRequestedDurationSeconds":request.duration_seconds}),
            ),
            ..Default::default()
        };
        let caption = Candidate {
            id: "youtube:H35xiJcS8RY".into(),
            provider: "youtube".into(),
            title: f["concertFullInfo"]["title"].as_str().unwrap().into(),
            ..Default::default()
        };
        let gate = |relationship, path| CandidateGateResult {
            path,
            artist_alias_lookahead: false,
            shared: SharedEvidenceRank {
                relationship,
                action: MatchAction::Inspect,
                proof_strength: ProofStrength::MetadataOnly,
                ambiguity_count: 0,
                alternative_category: 0,
            },
        };
        assert!(
            priority(
                &request,
                &caption,
                gate(MatchRelationship::Exact, CandidateGatePath::PolicyExact),
                MatchLevel::Balanced
            ) < priority(
                &request,
                &catalog,
                gate(
                    MatchRelationship::Unresolved,
                    CandidateGatePath::PolicyInspect
                ),
                MatchLevel::Balanced
            )
        );
        let mut another_release = catalog.clone();
        another_release.source_metadata.as_mut().unwrap()["catalogAlbum"] =
            json!("Another release");
        let locator_rank = |candidate: &Candidate| {
            priority(
                &request,
                candidate,
                gate(
                    MatchRelationship::Unresolved,
                    CandidateGatePath::PolicyInspect,
                ),
                MatchLevel::Balanced,
            )
        };
        assert!(locator_rank(&catalog) < locator_rank(&another_release));
        assert!(locator_rank(&another_release) < locator_rank(&caption));
    }

    #[test]
    fn flexible_rank_prefers_category_then_proof_then_duration() {
        let track = Track {
            duration_seconds: Some(200.),
            ..Track::default()
        };
        let candidate = |duration| Candidate {
            duration_seconds: Some(duration),
            ..Candidate::default()
        };
        let gate = |category, proof| CandidateGateResult {
            path: CandidateGatePath::PolicyAlternative,
            artist_alias_lookahead: false,
            shared: SharedEvidenceRank {
                relationship: MatchRelationship::Alternative,
                action: MatchAction::Accept,
                proof_strength: proof,
                ambiguity_count: 0,
                alternative_category: category,
            },
        };
        let p =
            |candidate: &Candidate, rank| priority(&track, candidate, rank, MatchLevel::Flexible);
        assert!(
            p(&candidate(230.), gate(1, ProofStrength::MetadataOnly))
                < p(&candidate(200.), gate(2, ProofStrength::AudioFingerprint))
        );
        assert!(
            p(
                &candidate(230.),
                gate(1, ProofStrength::RecordingIdentifier)
            ) < p(&candidate(200.), gate(1, ProofStrength::MetadataOnly))
        );
        assert!(
            p(&candidate(202.), gate(1, ProofStrength::MetadataOnly))
                < p(&candidate(220.), gate(1, ProofStrength::MetadataOnly))
        );
    }

    #[test]
    fn alias_lookahead_requires_inspect_for_unknown_artist_evidence_only() {
        use crate::recording_match::{
            AlternativeKind, ComparedEvidence, Comparison, MatchDimensions, MatchReason,
        };
        let assessment = |dimensions: MatchDimensions, action, relationship| MatchAssessment {
            relationship,
            action,
            alternative_kind: None::<AlternativeKind>,
            reasons: vec![MatchReason::InsufficientEvidence],
            dimensions,
            proof_strength: ProofStrength::MetadataOnly,
            evidence: None,
            playback_only: false,
        };
        let dimensions = || MatchDimensions {
            title: Comparison::Agree,
            artists: Comparison::Unknown,
            guests: Comparison::Unknown,
            version: Comparison::Unknown,
            runtime: Comparison::Agree,
            isrc: Comparison::Unknown,
            work: Comparison::Unknown,
        };
        let compared_evidence = |dimensions| ComparedEvidence {
            dimensions,
            proof_strength: ProofStrength::MetadataOnly,
            runtime_delta_seconds: None,
            missing_performers: Vec::new(),
            extra_performers: Vec::new(),
            unresolved_annotations: Vec::new(),
            identifier_conflict: false,
            complete_performer_credits: false,
            requested_performer_credits_complete: false,
            accent_folded_performer_match: false,
            scoped_artist_name_alias: None,
            scoped_artist_credit_set_alias: None,
            parsing_incomplete: false,
            incomplete_parsing_sources: Vec::new(),
            topic_credit_superset: false,
            conflicting_version_observations: false,
            recording_scoped_runtime_variant: None,
            recording_scoped_credit_variant: None,
            recording_scoped_isrc_membership: None,
            recording_scoped_title_alias: None,
            base_title_agrees_beside_unresolved_annotation: false,
            stage_name_credit_match: false,
        };
        let assessment_with_evidence = |fallback_dimensions, evidence_dimensions| MatchAssessment {
            relationship: MatchRelationship::Unresolved,
            action: MatchAction::Inspect,
            alternative_kind: None::<AlternativeKind>,
            reasons: vec![MatchReason::InsufficientEvidence],
            dimensions: fallback_dimensions,
            proof_strength: ProofStrength::MetadataOnly,
            evidence: Some(compared_evidence(evidence_dimensions)),
            playback_only: false,
        };
        let positive = assessment(
            dimensions(),
            MatchAction::Inspect,
            MatchRelationship::Unresolved,
        );
        assert!(artist_alias_lookahead_gap(&positive));
        let evidence_overrides_fallback = assessment_with_evidence(
            MatchDimensions {
                artists: Comparison::Conflict,
                ..dimensions()
            },
            dimensions(),
        );
        assert!(artist_alias_lookahead_gap(&evidence_overrides_fallback));
        let evidence_conflict_overrides_fallback = assessment_with_evidence(
            dimensions(),
            MatchDimensions {
                runtime: Comparison::Conflict,
                ..dimensions()
            },
        );
        assert!(!artist_alias_lookahead_gap(
            &evidence_conflict_overrides_fallback
        ));
        let gate = candidate_gate_result(&positive, &Track::default(), &Candidate::default());
        assert_eq!(gate.path, CandidateGatePath::PolicyInspect);
        assert!(gate.artist_alias_lookahead);

        let mutations: [fn(&mut MatchDimensions); 6] = [
            |d: &mut MatchDimensions| d.title = Comparison::Unknown,
            |d: &mut MatchDimensions| d.runtime = Comparison::Unknown,
            |d: &mut MatchDimensions| d.artists = Comparison::Conflict,
            |d: &mut MatchDimensions| d.guests = Comparison::Conflict,
            |d: &mut MatchDimensions| d.version = Comparison::Conflict,
            |d: &mut MatchDimensions| d.isrc = Comparison::Conflict,
        ];
        for mutate in mutations {
            let mut invalid = dimensions();
            mutate(&mut invalid);
            assert!(!artist_alias_lookahead_gap(&assessment(
                invalid,
                MatchAction::Inspect,
                MatchRelationship::Unresolved,
            )));
        }
        assert!(!artist_alias_lookahead_gap(&assessment(
            dimensions(),
            MatchAction::Accept,
            MatchRelationship::Unresolved,
        )));
        assert!(!artist_alias_lookahead_gap(&assessment(
            dimensions(),
            MatchAction::Inspect,
            MatchRelationship::Alternative,
        )));
        let no_unknown_credits = MatchDimensions {
            artists: Comparison::Agree,
            guests: Comparison::Agree,
            ..dimensions()
        };
        assert!(!artist_alias_lookahead_gap(&assessment(
            no_unknown_credits,
            MatchAction::Inspect,
            MatchRelationship::Unresolved,
        )));
        for reason in [
            MatchReason::SourceIdentityConflict,
            MatchReason::ConflictingRequestIdentifiers,
            MatchReason::TitleConflict,
            MatchReason::SoundtrackWorkConflict,
            MatchReason::ArtistConflict,
            MatchReason::GuestConflict,
            MatchReason::VersionConflict,
            MatchReason::IsrcConflict,
            MatchReason::RuntimeConflict,
            MatchReason::ConflictingRequestVersions,
            MatchReason::ConflictingCandidateVersions,
        ] {
            let mut conflict = assessment(
                dimensions(),
                MatchAction::Inspect,
                MatchRelationship::Unresolved,
            );
            conflict.reasons.push(reason);
            assert!(!artist_alias_lookahead_gap(&conflict), "{reason:?}");
        }
    }

    #[test]
    fn catalog_candidate_search_gap_is_reusable_for_ready_alias_context() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("lookahead.sqlite")).unwrap();
        let track = Track {
            id: "catalog:musicbrainz:recording".into(),
            provider: "catalog".into(),
            provider_id: "musicbrainz:recording".into(),
            title: "Minor Swing".into(),
            artist: "Django Reinhardt & Stéphane Grappelli".into(),
            duration_seconds: Some(195.0),
            ..Track::default()
        };
        let candidate = Candidate {
            id: "youtube:verified-row".into(),
            provider: "youtube".into(),
            title: "Minor Swing".into(),
            duration_seconds: Some(195.0),
            source_metadata: Some(serde_json::json!({
                "title":"Minor Swing",
                "duration":195
            })),
            ..Candidate::default()
        };
        let options = crate::recording_match::FlexibleMatchingOptions::default();
        assert!(candidate_has_artist_alias_lookahead(
            &track,
            &[],
            &[],
            None,
            &candidate,
            MatchLevel::Flexible,
            &store,
            options,
        ));

        let conflicting = Candidate {
            title: "Autumn Leaves".into(),
            ..candidate.clone()
        };
        assert!(!candidate_has_artist_alias_lookahead(
            &track,
            &[],
            &[],
            None,
            &conflicting,
            MatchLevel::Flexible,
            &store,
            options,
        ));

        let wrong_artist = Candidate {
            source_metadata: Some(serde_json::json!({
                "title":"Minor Swing",
                "duration":195,
                "artistNames":["Madonna"]
            })),
            ..candidate.clone()
        };
        assert!(!candidate_has_artist_alias_lookahead(
            &track,
            &[],
            &[],
            None,
            &wrong_artist,
            MatchLevel::Flexible,
            &store,
            options,
        ));

        let versioned_request = Track {
            version: Some("Live".into()),
            ..track.clone()
        };
        let studio_candidate = Candidate {
            title: "Minor Swing (Remix)".into(),
            ..candidate.clone()
        };
        assert!(!candidate_has_artist_alias_lookahead(
            &versioned_request,
            &[],
            &[],
            None,
            &studio_candidate,
            MatchLevel::Flexible,
            &store,
            options,
        ));

        let identified_request = Track {
            isrc: Some("USABC2600001".into()),
            ..track
        };
        let conflicting_identifier = Candidate {
            source_metadata: Some(serde_json::json!({
                "title":"Minor Swing",
                "duration":195,
                "isrc":"GBXYZ2600002"
            })),
            ..candidate
        };
        assert!(!candidate_has_artist_alias_lookahead(
            &identified_request,
            &[],
            &[],
            None,
            &conflicting_identifier,
            MatchLevel::Flexible,
            &store,
            options,
        ));
    }

    #[test]
    fn relationship_tier_precedes_topic_preference() {
        let alternative_topic = SharedEvidenceRank {
            relationship: MatchRelationship::Alternative,
            action: MatchAction::Inspect,
            proof_strength: ProofStrength::MetadataOnly,
            ambiguity_count: 0,
            alternative_category: 0,
        };
        let exact_generic = SharedEvidenceRank {
            relationship: MatchRelationship::Exact,
            action: MatchAction::Accept,
            proof_strength: ProofStrength::MetadataOnly,
            ambiguity_count: 0,
            alternative_category: 0,
        };
        assert!(
            shared_priority(exact_generic, CandidateGatePath::PolicyExact, 1,)
                < shared_priority(alternative_topic, CandidateGatePath::PolicyAlternative, 0,)
        );
        assert!(
            shared_priority(exact_generic, CandidateGatePath::PolicyExact, 0,)
                < shared_priority(exact_generic, CandidateGatePath::PolicyExact, 1,)
        );
    }

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let s = crate::test_support::open_store(&dir.path().join("test.sqlite")).unwrap();
        (dir, s)
    }

    #[test]
    fn shared_verifier_uses_only_exact_discogs_credit_variation_for_caption() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../src-tauri/fixtures/discogs-prolific-credit-identity.json"
        ))
        .unwrap();
        let track = crate::artists::parse_discogs_release_tracks(
            &fixture["release"],
            "38549214",
            "https://www.discogs.com/release/38549214",
            false,
            None,
        )
        .remove(0);
        let (directory, store) = store();
        store
            .set_retained_provider_cache(
                crate::artist_credit_aliases::DISCOGS_ALIAS_RELEASE_CACHE,
                "38549214",
                &fixture["release"],
            )
            .unwrap();
        for profile in fixture["profiles"].as_array().unwrap() {
            store
                .set_retained_provider_cache(
                    crate::artist_credit_aliases::DISCOGS_ALIAS_PROFILE_CACHE,
                    &profile["id"].as_u64().unwrap().to_string(),
                    profile,
                )
                .unwrap();
        }
        let mut aliases =
            crate::artist_credit_aliases::cached_verified_playback_artist_aliases(&store, &track);
        let title = fixture["officialTitle"].as_str().unwrap();
        let candidate = || Candidate {
            provider: "youtube".into(),
            id: "youtube:vqDoiUMuqQA".into(),
            title: title.into(),
            confidence: "review".into(),
            permission: "unknown".into(),
            ..Candidate::default()
        };
        let audio = |resolved_title: &str| acquisition::PreviewAudio {
            provider_session: None,
            url: "https://example.invalid/audio".into(),
            mime_type: "audio/mp4".into(),
            codec: Some("aac".into()),
            bitrate_kbps: Some(128.0),
            duration_seconds: Some(180.0),
            source_metadata: Some(json!({
                "provider":"youtube",
                "resolvedProviderId":"vqDoiUMuqQA",
                "sourceMetadataOrigin":"ytDlpFullInfo",
                "channel":"Nipsey Hussle",
                "channelId":"UC1234567890123456789012",
                "channelIsVerified":true
            })),
            resolved_title: Some(resolved_title.to_owned()),
            resolved_provider_id: Some("vqDoiUMuqQA".into()),
            chapters: Some(vec![]),
            selected_format_id: Some("140".into()),
            selected_format_has_video: false,
            expected_content_length: None,
            headers: vec![],
        };
        let mut matched_candidate = candidate();
        super::super::include_candidate_aliases(
            &mut aliases,
            &track,
            &matched_candidate,
            Some(&audio(title)),
        );
        let typed_alias = super::super::discogs_credit_variant_for_fresh_caption(
            &aliases,
            &track,
            &matched_candidate,
            &audio(title),
        )
        .expect("the full caption should match the exact cached Discogs credit set");
        assert_eq!(
            typed_alias.requested_credits,
            vec!["Nipsey Hussle", "Bino Rideaux", "James Fauntleroy II"]
        );
        assert_eq!(
            typed_alias.candidate_credits,
            vec!["Nipsey Hussle", "Bino Rideaux", "James Fauntleroy"]
        );
        let proof = verify_with_discogs_credit_variant(
            &track,
            aliases.tracks(),
            aliases.isrc_enriched(),
            aliases.verified_recording_isrc(),
            &mut matched_candidate,
            &audio(title),
            true,
            MatchLevel::Balanced,
            &store,
            Some(&typed_alias),
        );
        assert!(proof.is_some());
        let matched = crate::recording_match_context::assess_with_artist_credit_set_variant(
            &store,
            &track,
            &matched_candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
            aliases.tracks(),
            aliases.isrc_enriched(),
            aliases.verified_recording_isrc(),
            &typed_alias,
        );
        assert_eq!(matched.relationship, MatchRelationship::Probable);
        assert_eq!(matched.action, MatchAction::Accept);
        assert_eq!(matched.proof_strength, ProofStrength::MetadataOnly);
        let evidence = matched.evidence.unwrap();
        assert_eq!(evidence.dimensions.runtime, Comparison::Unknown);
        assert_eq!(
            evidence
                .scoped_artist_credit_set_alias
                .unwrap()
                .evidence_scope,
            "exactDiscogsReleaseArtistNameVariationsOnly"
        );
        assert!(track.duration_seconds.is_none());

        for rejected_title in [
            "Nipsey Hussle and Bino Rideaux (feat. Other Guest) - Sacrifices (Official Audio)",
            "Nipsey Hussle and Bino Rideaux - Sacrifices (Official Audio)",
        ] {
            let mut rejected_candidate = candidate();
            let rejected_audio = audio(rejected_title);
            super::super::include_candidate_aliases(
                &mut aliases,
                &track,
                &rejected_candidate,
                Some(&rejected_audio),
            );
            let variant = super::super::discogs_credit_variant_for_fresh_caption(
                &aliases,
                &track,
                &rejected_candidate,
                &rejected_audio,
            );
            assert!(variant.is_none());
            assert!(verify_with_discogs_credit_variant(
                &track,
                aliases.tracks(),
                aliases.isrc_enriched(),
                aliases.verified_recording_isrc(),
                &mut rejected_candidate,
                &rejected_audio,
                true,
                MatchLevel::Balanced,
                &store,
                variant.as_ref(),
            )
            .is_none());
        }

        let mut manual = track.clone();
        manual.provenance["manualFields"] = json!({"artist":true});
        let manual_aliases =
            crate::artist_credit_aliases::cached_verified_playback_artist_aliases(&store, &manual);
        assert!(super::super::discogs_credit_variant_for_fresh_caption(
            &manual_aliases,
            &manual,
            &candidate(),
            &audio(title),
        )
        .is_none());
        let mut manual_candidate = candidate();
        assert!(verify_with_discogs_credit_variant(
            &manual,
            manual_aliases.tracks(),
            manual_aliases.isrc_enriched(),
            manual_aliases.verified_recording_isrc(),
            &mut manual_candidate,
            &audio(title),
            true,
            MatchLevel::Balanced,
            &store,
            None,
        )
        .is_none());
        drop(directory);
    }
    fn request() -> Track {
        Track {
            id: "spotify:abcdefghijklmnopqrstuv".into(),
            provider: "spotify".into(),
            provider_id: "abcdefghijklmnopqrstuv".into(),
            title: "Song".into(),
            artist: "Artist".into(),
            duration_seconds: Some(180.),
            provenance: json!({}),
            ..Track::default()
        }
    }
    fn candidate() -> Candidate {
        Candidate {
            id: "youtube:abcdefghijk".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=abcdefghijk".into(),
            title: "Song".into(),
            duration_seconds: Some(180.),
            source_metadata: Some(json!({"artists":["Artist"],"artistCount":1})),
            ..Candidate::default()
        }
    }

    #[test]
    fn old_evaluator_acceptance_is_discarded_and_current_policy_is_reassessed() {
        let (_directory, store) = store();
        let track = request();
        for old_version in ["27", "28"] {
            let mut candidate = candidate();
            candidate.source_metadata.as_mut().unwrap()["matching"] = json!({
                "evaluatorVersion":old_version,
                "level":"exact",
                "assessment":{"action":"accept","relationship":"sameRecording"}
            });

            assert_ne!(VERSION, old_version);
            assert!(!cached_direct_allowed(
                &store,
                &track,
                &candidate,
                MatchLevel::Exact,
                Default::default(),
            ));
            let current = recording_match::assess(
                &track,
                &candidate,
                MatchLevel::Exact,
                MatchStage::Resolved,
            );
            assert_eq!(current.dimensions.title, Comparison::Agree);
            assert_eq!(
                candidate.source_metadata.as_ref().unwrap()["matching"]["evaluatorVersion"],
                old_version
            );
        }
    }
    #[test]
    fn search_ranking_spends_attempts_on_plausible_candidates_first() {
        let request = Track {
            title: "Song".into(),
            artist: "Band".into(),
            album: Some("Album".into()),
            duration_seconds: Some(200.0),
            ..Track::default()
        };
        let inspect = CandidateGateResult {
            path: CandidateGatePath::PolicyInspect,
            artist_alias_lookahead: false,
            shared: SharedEvidenceRank {
                relationship: MatchRelationship::Unresolved,
                action: MatchAction::Inspect,
                proof_strength: ProofStrength::MetadataOnly,
                ambiguity_count: 0,
                alternative_category: 0,
            },
        };
        let candidate =
            |id: &str, title: &str, uploader: &str, duration: f64, album: Option<&str>| Candidate {
                id: format!("youtube:{id}"),
                provider: "youtube".into(),
                title: title.into(),
                uploader: Some(uploader.into()),
                duration_seconds: Some(duration),
                source_metadata: Some(json!({
                    "provider":"youtube","sourceMetadataOrigin":"ytDlpCandidateMetadata",
                    "resolvedProviderId":id,"track":title,"duration":duration,"album":album
                })),
                ..Candidate::default()
            };
        let topic = candidate("topic", "Song", "Band - Topic", 200.5, Some("Album"));
        let lyric = candidate("lyric", "Song", "Lyrics Channel", 200.5, None);
        let wrong_length = candidate("long", "Song", "Band", 260.0, None);
        let live = candidate("live", "Song (Live)", "Band", 200.0, None);
        for level in [MatchLevel::Balanced, MatchLevel::Flexible] {
            let rank = |candidate: &Candidate| priority(&request, candidate, inspect, level);
            assert!(rank(&topic) < rank(&lyric), "{level:?}");
            assert!(rank(&lyric) < rank(&wrong_length), "{level:?}");
            assert!(rank(&lyric) < rank(&live), "{level:?}");
            // Stronger policy evidence still outranks plausibility.
            let probable = CandidateGateResult {
                path: CandidateGatePath::PolicyProbable,
                shared: SharedEvidenceRank {
                    relationship: MatchRelationship::Probable,
                    ..inspect.shared
                },
                ..inspect
            };
            assert!(
                priority(&request, &wrong_length, probable, level) < rank(&topic),
                "{level:?}"
            );
        }
    }

    #[test]
    fn live_amame_search_candidate_is_eligible_for_bounded_inspection() {
        let (_dir, store) = store();
        let track = Track {
            id: "spotify:6wu6sIm3bL3KKRVXfNoaAl".into(),
            provider: "spotify".into(),
            provider_id: "6wu6sIm3bL3KKRVXfNoaAl".into(),
            title: "Ámame".into(),
            artist: "Maryto y su Salsón".into(),
            duration_seconds: Some(237.257),
            ..Track::default()
        };
        // Read-only provider search returned this exact raw candidate and
        // yt-dlp candidate metadata. Its Artist field is not provider data;
        // the parsed list row inferred `Amame` from this caption.
        let candidate = Candidate {
            id: "youtube:StdOHMvDlas".into(),
            provider: "youtube".into(),
            title: "Amame - Maryto y su Salson".into(),
            uploader: Some("Maryto y su Salson Oficial".into()),
            duration_seconds: Some(240.0),
            source_metadata: Some(json!({
                "catalogTitle":"Amame - Maryto y su Salson",
                "duration":240.0,
                "extractor":true,
                "resolvedProviderId":"StdOHMvDlas",
                "sourceMetadataOrigin":"ytDlpCandidateMetadata",
                "track":"Amame - Maryto y su Salson"
            })),
            ..Candidate::default()
        };
        let gate = evaluate(
            &track,
            &[],
            &[],
            None,
            &candidate,
            MatchLevel::Exact,
            &store,
        );
        assert!(
            matches!(
                gate.path,
                CandidateGatePath::PolicyExact
                    | CandidateGatePath::PolicyProbable
                    | CandidateGatePath::PolicyInspect
            ),
            "{gate:?} {:?}",
            crate::recording_match::assess(
                &track,
                &candidate,
                MatchLevel::Exact,
                MatchStage::Search
            )
        );
    }
    #[test]
    fn flexible_shared_rank_keeps_same_recording_ahead_of_version_alternative() {
        let (_dir, store) = store();
        let track = Track {
            version: Some("Original Mix".into()),
            ..request()
        };
        let mut same = candidate();
        same.title = "Song (Original Mix)".into();
        let mut alternative = candidate();
        alternative.title = "Song (Alice Remix)".into();

        let same_assessment = assessment(
            &store,
            &track,
            &[],
            &[],
            None,
            &same,
            MatchLevel::Flexible,
            MatchStage::Search,
        );
        let alternative_assessment = assessment_with_options(
            &store,
            &track,
            &[],
            &[],
            None,
            &alternative,
            MatchLevel::Flexible,
            MatchStage::Search,
            crate::recording_match::FlexibleMatchingOptions {
                allow_other_mixes: true,
                ..Default::default()
            },
        );

        let disabled = assessment(
            &store,
            &track,
            &[],
            &[],
            None,
            &alternative,
            MatchLevel::Flexible,
            MatchStage::Search,
        );
        assert_eq!(disabled.action, MatchAction::Reject);
        assert_eq!(same_assessment.relationship, MatchRelationship::Exact);
        assert_eq!(
            alternative_assessment.relationship,
            MatchRelationship::Alternative
        );
        assert_eq!(alternative_assessment.action, MatchAction::Inspect);
        let same_rank = SharedEvidenceRank::from_assessment(&same_assessment);
        let alternative_rank = SharedEvidenceRank::from_assessment(&alternative_assessment);
        assert!(
            shared_priority(same_rank, CandidateGatePath::PolicyExact, 1)
                < shared_priority(alternative_rank, CandidateGatePath::PolicyAlternative, 0)
        );
    }

    #[test]
    fn competing_versions_remain_alternatives_and_missing_version_stays_unknown() {
        let (_dir, store) = store();
        let request_without_version = request();
        let canonical = candidate();
        let mut alice_remix = candidate();
        alice_remix.title = "Song (Alice Remix)".into();
        let mut bob_remix = candidate();
        bob_remix.title = "Song (Bob Remix)".into();
        let probable = Candidate {
            id: "monochrome:catalog-1".into(),
            provider: "monochrome".into(),
            title: "Song".into(),
            duration_seconds: Some(180.0),
            source_metadata: Some(json!({
                "provider":"monochrome",
                "trackId":"catalog-1",
                "catalogTitle":"Song",
                "artistNames":["Artist", "Unrequested Performer"],
                "artistCount":2,
                "duration":180.0
            })),
            ..Candidate::default()
        };

        for level in [
            MatchLevel::Exact,
            MatchLevel::Balanced,
            MatchLevel::Flexible,
        ] {
            let canonical_assessment = assessment(
                &store,
                &request_without_version,
                &[],
                &[],
                None,
                &canonical,
                level,
                MatchStage::Resolved,
            );
            let alice_assessment = assessment_with_options(
                &store,
                &request_without_version,
                &[],
                &[],
                None,
                &alice_remix,
                level,
                MatchStage::Resolved,
                crate::recording_match::FlexibleMatchingOptions {
                    allow_other_mixes: true,
                    ..Default::default()
                },
            );
            let bob_assessment = assessment_with_options(
                &store,
                &request_without_version,
                &[],
                &[],
                None,
                &bob_remix,
                level,
                MatchStage::Resolved,
                crate::recording_match::FlexibleMatchingOptions {
                    allow_other_mixes: true,
                    ..Default::default()
                },
            );
            let probable_assessment = assessment(
                &store,
                &request_without_version,
                &[],
                &[],
                None,
                &probable,
                level,
                MatchStage::Resolved,
            );

            assert_eq!(canonical_assessment.relationship, MatchRelationship::Exact);
            assert_ne!(alice_assessment.relationship, MatchRelationship::Exact);
            assert_ne!(bob_assessment.relationship, MatchRelationship::Exact);
            if level == MatchLevel::Flexible {
                assert_eq!(
                    alice_assessment.relationship,
                    MatchRelationship::Alternative
                );
                assert_eq!(bob_assessment.relationship, MatchRelationship::Alternative);
            } else {
                assert_eq!(alice_assessment.action, MatchAction::Reject);
                assert_eq!(bob_assessment.action, MatchAction::Reject);
            }
            if level == MatchLevel::Balanced || level == MatchLevel::Flexible {
                assert_eq!(
                    probable_assessment.relationship,
                    MatchRelationship::Probable
                );
                let probable_rank = SharedEvidenceRank::from_assessment(&probable_assessment);
                assert!(
                    shared_priority(probable_rank, CandidateGatePath::PolicyProbable, 1)
                        < shared_priority(
                            SharedEvidenceRank::from_assessment(&alice_assessment),
                            CandidateGatePath::PolicyAlternative,
                            1,
                        )
                );
            }

            let canonical_rank = SharedEvidenceRank::from_assessment(&canonical_assessment);
            let alice_rank = SharedEvidenceRank::from_assessment(&alice_assessment);
            let bob_rank = SharedEvidenceRank::from_assessment(&bob_assessment);
            assert!(
                shared_priority(canonical_rank, CandidateGatePath::PolicyExact, 1)
                    < shared_priority(alice_rank, CandidateGatePath::PolicyAlternative, 0)
            );
            // Neither named remix has stronger request-specific evidence; don't
            // let a legacy numeric score manufacture a preferred edition.
            assert_eq!(
                shared_priority(alice_rank, CandidateGatePath::PolicyAlternative, 1),
                shared_priority(bob_rank, CandidateGatePath::PolicyAlternative, 1)
            );
        }

        let mut request_for_live = request_without_version;
        request_for_live.version = Some("Live".into());
        let missing_version = candidate();
        let mut conflicting_version = candidate();
        conflicting_version.title = "Song (Remix)".into();
        for level in [
            MatchLevel::Exact,
            MatchLevel::Balanced,
            MatchLevel::Flexible,
        ] {
            let missing = assessment(
                &store,
                &request_for_live,
                &[],
                &[],
                None,
                &missing_version,
                level,
                MatchStage::Resolved,
            );
            let default_conflict = assessment(
                &store,
                &request_for_live,
                &[],
                &[],
                None,
                &conflicting_version,
                level,
                MatchStage::Resolved,
            );
            let conflict = assessment_with_options(
                &store,
                &request_for_live,
                &[],
                &[],
                None,
                &conflicting_version,
                level,
                MatchStage::Resolved,
                crate::recording_match::FlexibleMatchingOptions {
                    allow_other_mixes: true,
                    allow_other_performances: true,
                    ..Default::default()
                },
            );
            assert_eq!(default_conflict.action, MatchAction::Reject);
            assert_eq!(missing.dimensions.version, Comparison::Unknown);
            assert_ne!(missing.dimensions.version, Comparison::Conflict);
            assert_eq!(conflict.dimensions.version, Comparison::Conflict);
            if level == MatchLevel::Flexible {
                // Flexible can recognize the otherwise matching recording,
                // but a missing requested version still requires enrichment
                // and is never auto-accepted.
                assert_eq!(missing.relationship, MatchRelationship::Probable);
                assert_eq!(missing.action, MatchAction::Enrich);
                assert_eq!(conflict.relationship, MatchRelationship::Alternative);
            } else {
                assert_eq!(missing.action, MatchAction::Enrich);
                assert_eq!(conflict.action, MatchAction::Reject);
            }
        }
    }

    fn audio(title: &str, names: Value) -> acquisition::PreviewAudio {
        acquisition::PreviewAudio {
            provider_session: None,
            url: "https://example.invalid/audio".into(),
            mime_type: "audio/mp4".into(),
            codec: Some("aac".into()),
            bitrate_kbps: None,
            duration_seconds: Some(180.),
            selected_format_id: None,
            selected_format_has_video: false,
            source_metadata: Some(
                json!({"provider":"youtube","artists":names,"artistCount":1,"track":title}),
            ),
            resolved_title: Some(title.into()),
            resolved_provider_id: Some("abcdefghijk".into()),
            chapters: Some(vec![]),
            expected_content_length: None,
            headers: vec![],
        }
    }

    #[test]
    fn separatorless_title_performer_upload_is_searched_inspected_and_accepted() {
        let (_directory, store) = store();
        let options = crate::recording_match::FlexibleMatchingOptions::default();
        let track = Track {
            provider: "discogs".into(),
            title: "I Yust Go Nuts At Christmas".into(),
            artist: "Stan Boreson And Doug Setterberg".into(),
            album: Some("Stan And Doug Yust Go Nuts At Christmas".into()),
            duration_seconds: Some(182.0),
            ..request()
        };
        let queries = acquisition::playback_search_queries(&track, None);
        assert!(
            queries.iter().any(|query| {
                let query = query.to_lowercase();
                query.contains("boreson") && query.contains("yust go nuts")
            }),
            "{queries:?}"
        );
        let caption = "I Yust Go Nuts At Christmas Stan Boreson";
        let row = Candidate {
            provider: "youtube".into(),
            id: "youtube:9SFdCowl75k".into(),
            url: "https://www.youtube.com/watch?v=9SFdCowl75k".into(),
            title: caption.into(),
            uploader: Some("deanage1969".into()),
            duration_seconds: Some(184.0),
            source_metadata: Some(json!({
                "sourceMetadataOrigin":"ytDlpCandidateMetadata",
                "resolvedProviderId":"9SFdCowl75k",
                "track":caption
            })),
            ..candidate()
        };
        let gate = |row: &Candidate| {
            evaluate_with_options(
                &track,
                &[],
                &[],
                None,
                row,
                MatchLevel::Flexible,
                &store,
                options,
            )
        };
        let lead = gate(&row);
        assert_eq!(lead.path, CandidateGatePath::PolicyInspect);
        assert_eq!(lead.shared.proof_strength, ProofStrength::MetadataOnly);
        let yogi = Candidate {
            title: "I Yust Go Nuts At Christmas Yogi Yorgesson".into(),
            duration_seconds: Some(195.0),
            source_metadata: None,
            ..row.clone()
        };
        assert_eq!(gate(&yogi).path, CandidateGatePath::Rejected);

        let verified = |description: &str| {
            let info = json!({
                "id":"9SFdCowl75k",
                "title":caption,
                "duration":184,
                "uploader":"deanage1969",
                "channel":"deanage1969",
                "artist":null,
                "track":null,
                "album":null,
                "description":description
            });
            let fields = acquisition::extractor_identity_fields(&row, &info);
            let mut extracted = audio(caption, json!([]));
            extracted.duration_seconds = fields.duration_seconds;
            extracted.source_metadata = fields.source_metadata;
            extracted.resolved_title = fields.resolved_title;
            extracted.resolved_provider_id = fields.resolved_provider_id;
            let mut resolved = row.clone();
            verify_with_discogs_credit_variant_and_options(
                &track,
                &[],
                &[],
                None,
                &mut resolved,
                &extracted,
                true,
                MatchLevel::Flexible,
                &store,
                None,
                options,
            )
            .map(|_| resolved)
        };
        let accepted = verified("Stan Boreson and Doug Setterberg\n\n\n-\nCreated with a tool")
            .expect("the complete roster line verifies the upload");
        let cached = bounded_identity_metadata(accepted.source_metadata.as_ref().unwrap());
        assert_eq!(
            cached["youtubeDescriptionRosterLines"],
            json!(["Stan Boreson and Doug Setterberg"])
        );
        for description in [
            "Stan Boreson",
            "Yogi Yorgesson and Stan Boreson",
            "Stan Boreson and Doug Setterberg\nKaraoke version",
        ] {
            assert!(verified(description).is_none(), "{description}");
        }
    }

    #[test]
    fn flexible_caption_inspection_cannot_create_unverified_playback() {
        let (_directory, store) = store();
        let options = crate::recording_match::FlexibleMatchingOptions {
            allow_different_lengths: true,
            max_shorter_by_seconds: 30,
            max_longer_by_seconds: 30,
            ..Default::default()
        };
        let track = Track {
            title: "Águas de Março".into(),
            artist: "João Gilberto".into(),
            duration_seconds: Some(323.657),
            ..request()
        };
        let caption = "ÁGUAS DE MARÇO - JOÃO GILBERTO";
        let row = Candidate {
            title: caption.into(),
            uploader: Some("Fixture uploader".into()),
            duration_seconds: Some(324.0),
            source_metadata: None,
            ..candidate()
        };
        let gate = evaluate_with_options(
            &track,
            &[],
            &[],
            None,
            &row,
            MatchLevel::Flexible,
            &store,
            options,
        );
        assert_eq!(gate.path, CandidateGatePath::PolicyInspect);
        assert_eq!(gate.shared.proof_strength, ProofStrength::MetadataOnly);

        let mut extracted = audio(caption, json!([]));
        extracted.duration_seconds = row.duration_seconds;
        let metadata = extracted.source_metadata.as_mut().unwrap();
        metadata["sourceMetadataOrigin"] = json!("ytDlpFullInfo");
        metadata["resolvedProviderId"] = json!("abcdefghijk");
        metadata["catalogTitle"] = json!(caption);
        metadata["artistCount"] = json!(0);
        assert!(verify_with_discogs_credit_variant_and_options(
            &track,
            &[],
            &[],
            None,
            &mut row.clone(),
            &extracted,
            true,
            MatchLevel::Flexible,
            &store,
            None,
            options,
        )
        .is_none());

        let mut exact = audio("Águas de Março", json!(["João Gilberto"]));
        exact.duration_seconds = row.duration_seconds;
        assert!(verify_with_discogs_credit_variant_and_options(
            &track,
            &[],
            &[],
            None,
            &mut row.clone(),
            &exact,
            true,
            MatchLevel::Flexible,
            &store,
            None,
            options,
        )
        .is_some());
    }

    #[test]
    fn traced_verification_rejects_album_credit_projection_for_another_request() {
        let (_directory, store) = store();
        let mut track = request();
        track.album = Some("Requested album".into());
        let mut resolved_audio = audio("Song", json!(["Artist"]));
        let metadata = resolved_audio.source_metadata.as_mut().unwrap();
        metadata["artistCreditSource"] = json!("youtubeMusicCatalogVerifiedAlbum");
        metadata["catalogRequestedAlbum"] = json!("Another album");
        metadata["catalogRequestedDurationSeconds"] = json!(180.);
        let mut source = candidate();
        assert!(verify_with_discogs_credit_variant_and_options_traced(
            &track,
            &[],
            &[],
            None,
            &mut source,
            &resolved_audio,
            true,
            MatchLevel::Balanced,
            &store,
            None,
            crate::recording_match::FlexibleMatchingOptions::default(),
            None,
        )
        .is_none());
    }

    #[test]
    fn remaster_verification_uses_fresh_audio_identity_instead_of_search_metadata() {
        let (_directory, store) = store();
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../src-tauri/fixtures/i-will-remastered-2009-candidate.json"
        ))
        .unwrap();
        let track: Track = serde_json::from_value(fixture["request"].clone()).unwrap();
        let search: Candidate = serde_json::from_value(fixture["candidate"].clone()).unwrap();
        // Synthetic resolver response with explicit complete credits. The
        // captured search metadata above does not establish this evidence.
        let mut fresh = audio("I Will (2009 Digital Remaster)", json!(["The Beatles"]));
        fresh.resolved_provider_id = Some("p-abNGP1BK4".into());
        fresh.duration_seconds = Some(106.0);
        let metadata = fresh.source_metadata.as_mut().unwrap();
        metadata["resolvedProviderId"] = json!("p-abNGP1BK4");
        metadata["sourceMetadataOrigin"] = json!("ytDlpFullInfo");
        metadata["performerCreditsComplete"] = json!(true);
        metadata["duration"] = json!(106.0);

        let verify_audio = |audio: &acquisition::PreviewAudio| {
            verify(
                &track,
                &[],
                &[],
                None,
                &mut search.clone(),
                audio,
                true,
                MatchLevel::Balanced,
                &store,
            )
        };
        assert!(verify_audio(&fresh).is_some());
        let mut wrong_id = fresh.clone();
        wrong_id.resolved_provider_id = Some("other-video".into());
        assert!(verify_audio(&wrong_id).is_none());
        let mut missing_id = fresh.clone();
        missing_id.resolved_provider_id = None;
        assert!(verify_audio(&missing_id).is_none());
        let mut wrong_artist = fresh.clone();
        wrong_artist.source_metadata.as_mut().unwrap()["artists"] = json!(["The Who"]);
        assert!(verify_audio(&wrong_artist).is_none());
        for title in ["I Will (Live)", "I Will (Remastered 2010)"] {
            let mut other_version = fresh.clone();
            other_version.resolved_title = Some(title.into());
            other_version.source_metadata.as_mut().unwrap()["track"] = json!(title);
            assert!(verify_audio(&other_version).is_none(), "{title}");
        }
    }
    #[test]
    fn explicit_bandcamp_page_binds_numeric_source_before_playback() {
        let (_dir, s) = store();
        let mut c = Candidate {
            provider: "bandcamp".into(),
            url: "https://artist.bandcamp.com/track/song".into(),
            ..Default::default()
        };
        let mut a = audio("Song", json!(["Artist"]));
        a.resolved_provider_id = Some("123456".into());
        assert!(verify(
            &request(),
            &[],
            &[],
            None,
            &mut c,
            &a,
            false,
            MatchLevel::Balanced,
            &s
        )
        .is_some());
        assert_eq!(c.id, "bandcamp:123456");
        a.resolved_provider_id = Some("not-a-track-id".into());
        c.id.clear();
        assert!(verify(
            &request(),
            &[],
            &[],
            None,
            &mut c,
            &a,
            false,
            MatchLevel::Balanced,
            &s
        )
        .is_none());
    }

    #[test]
    fn artist_alias_match_never_overrides_a_different_resolved_source_id() {
        let (_dir, store) = store();
        let track = request();
        let alias = Track {
            artist: "Alias Artist".into(),
            ..track.clone()
        };
        let aliases = vec![alias];
        let resolved = audio("Song", json!(["Alias Artist"]));
        assert!(
            verify(
                &track,
                &aliases,
                &[],
                None,
                &mut candidate(),
                &resolved,
                false,
                MatchLevel::Flexible,
                &store
            )
            .is_some(),
            "the alias can identify the matching recording on its exact source"
        );
        let mut different_source = resolved;
        different_source.resolved_provider_id = Some("differentid".into());
        assert!(
            verify(
                &track,
                &aliases,
                &[],
                None,
                &mut candidate(),
                &different_source,
                false,
                MatchLevel::Flexible,
                &store
            )
            .is_none(),
            "even a matching artist alias cannot authorize another source ID"
        );
    }

    #[test]
    fn fresh_evidence_replaces_search_identity_and_binds_provider_id() {
        let (_dir, s) = store();
        let t = request();
        let mut c = candidate();
        assert!(verify(
            &t,
            &[],
            &[],
            None,
            &mut c,
            &audio("Song", json!(["Wrong Artist"])),
            true,
            MatchLevel::Balanced,
            &s
        )
        .is_none());
        let mut a = audio("Song", json!(["Artist"]));
        a.resolved_provider_id = Some("differentid".into());
        assert!(verify(
            &t,
            &[],
            &[],
            None,
            &mut c,
            &a,
            false,
            MatchLevel::Flexible,
            &s
        )
        .is_none());
        assert!(verify(
            &t,
            &[],
            &[],
            None,
            &mut c,
            &audio("Song", json!(["Artist"])),
            true,
            MatchLevel::Balanced,
            &s
        )
        .is_some());
        assert_eq!(
            c.source_metadata.as_ref().unwrap()["matching"]["level"],
            "balanced"
        );
    }
    #[test]
    fn vocal_edit_search_reaches_inspection_and_fresh_complete_credits_verify() {
        let (_dir, s) = store();
        let t = Track {
            id: "spotify:47ymc88dn5leh2YhetiqDT".into(),
            provider: "spotify".into(),
            provider_id: "47ymc88dn5leh2YhetiqDT".into(),
            artist: "El Búho, Gotopo".into(),
            title: "Mañana Tepotzlan - Vocal Edit".into(),
            duration_seconds: Some(270.),
            provenance: json!({"catalog":{"provider":"spotify","verified":true,"artistCount":2,
                "artists":[{"provider":"spotify","id":"1I7FVmvisCtSFzmm87mbLR","name":"El Búho"},
                    {"provider":"spotify","id":"0rmwkyTOL6DJ3GISXikmUF","name":"Gotopo"}]}}),
            ..Track::default()
        };
        let c = Candidate {
            id: "youtube:2fT_ojy_tYc".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=2fT_ojy_tYc".into(),
            title: "Mañana Tepotzlan (Vocal Edit)".into(),
            uploader: Some("El Búho".into()),
            duration_seconds: Some(270.),
            confidence: "low".into(),
            permission: "unknown".into(),
            source_metadata: Some(json!({"track":"Mañana Tepotzlan (Vocal Edit)",
                "catalogTitle":"Mañana Tepotzlan (Vocal Edit)","duration":270,
                "extractor":true,"resolvedProviderId":"2fT_ojy_tYc","sourceMetadataOrigin":"ytDlpCandidateMetadata"})),
            ..Candidate::default()
        };
        let (gate, diagnostic) =
            evaluate_with_diagnostics(&t, &[], &[], None, &c, MatchLevel::Balanced, &s);
        assert!(gate.accepted(), "{diagnostic:?}");
        assert_eq!(diagnostic.action, MatchAction::Inspect);
        assert_ne!(
            assessment(
                &s,
                &t,
                &[],
                &[],
                None,
                &c,
                MatchLevel::Balanced,
                MatchStage::Resolved
            )
            .action,
            MatchAction::Accept
        );
        let mut fresh = audio(
            "Mañana Tepotzlan (Vocal Edit)",
            json!(["El Búho", "Gotopo"]),
        );
        fresh.resolved_provider_id = Some("2fT_ojy_tYc".into());
        fresh.duration_seconds = Some(270.);
        fresh.source_metadata = Some(json!({"artists":["El Búho","Gotopo"],"artistCount":2,
            "track":"Mañana Tepotzlan (Vocal Edit)","catalogTitle":"Mañana Tepotzlan (Vocal Edit)",
            "duration":270,"extractor":true,"resolvedProviderId":"2fT_ojy_tYc","sourceMetadataOrigin":"ytDlpFullInfo"}));
        assert!(verify(
            &t,
            &[],
            &[],
            None,
            &mut c.clone(),
            &fresh,
            true,
            MatchLevel::Balanced,
            &s
        )
        .is_some());
        // Search relevance never overrides contradictory fresh metadata.
        for bad in ["missing performer", "wrong edit", "changed source"] {
            let mut other = fresh.clone();
            match bad {
                "missing performer" => {
                    other.source_metadata.as_mut().unwrap()["artists"] = json!(["El Búho"]);
                    other.source_metadata.as_mut().unwrap()["artistCount"] = json!(1);
                }
                "wrong edit" => {
                    other.resolved_title = Some("Mañana Tepotzlan (Instrumental)".into());
                    other.source_metadata.as_mut().unwrap()["track"] =
                        json!("Mañana Tepotzlan (Instrumental)");
                    other.source_metadata.as_mut().unwrap()["catalogTitle"] =
                        json!("Mañana Tepotzlan (Instrumental)");
                }
                _ => other.resolved_provider_id = Some("differentid".into()),
            }
            assert!(
                verify(
                    &t,
                    &[],
                    &[],
                    None,
                    &mut c.clone(),
                    &other,
                    true,
                    MatchLevel::Balanced,
                    &s
                )
                .is_none(),
                "{bad}"
            );
        }
    }
    #[test]
    fn fresh_and_reopened_evidence_produce_the_same_balanced_decision() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("fresh-restored-evidence.sqlite");
        let track = request();
        let fresh_store = crate::test_support::open_store(&path).unwrap();
        let mut fresh = candidate();
        assert!(verify(
            &track,
            &[],
            &[],
            None,
            &mut fresh,
            &audio("Song", json!(["Artist"])),
            true,
            MatchLevel::Balanced,
            &fresh_store,
        )
        .is_some());
        let fresh_decision = assessment(
            &fresh_store,
            &track,
            &[],
            &[],
            None,
            &fresh,
            MatchLevel::Balanced,
            MatchStage::Resolved,
        );
        drop(fresh_store);

        let reopened = crate::test_support::open_store(&path).unwrap();
        let mut restored = candidate();
        restore_evidence(&reopened, &track, &mut restored, MatchLevel::Balanced);
        let restored_decision = assessment(
            &reopened,
            &track,
            &[],
            &[],
            None,
            &restored,
            MatchLevel::Balanced,
            MatchStage::Resolved,
        );
        assert_eq!(restored_decision, fresh_decision);
    }

    #[test]
    fn alternative_cache_cannot_be_reused_at_exact_and_keeps_actual_title() {
        let (_dir, s) = store();
        let t = request();
        let mut c = candidate();
        let mut a = audio("Song (Live)", json!(["Artist"]));
        a.duration_seconds = Some(180.);
        assert!(verify(
            &t,
            &[],
            &[],
            None,
            &mut c.clone(),
            &a,
            true,
            MatchLevel::Flexible,
            &s
        )
        .is_none());
        assert!(verify_with_discogs_credit_variant_and_options(
            &t,
            &[],
            &[],
            None,
            &mut c,
            &a,
            true,
            MatchLevel::Flexible,
            &s,
            None,
            crate::recording_match::FlexibleMatchingOptions {
                allow_other_performances: true,
                ..Default::default()
            },
        )
        .is_some());
        assert_eq!(
            c.source_metadata.as_ref().unwrap()["matching"]["assessment"]["relationship"],
            "alternative"
        );
        assert_eq!(c.title, "Song (Live)");
        let identity = recording_identity_fingerprint(&t).unwrap();
        assert!(s
            .get_matching_evidence(
                &t.id,
                &identity,
                "youtube",
                "abcdefghijk",
                VERSION,
                MatchLevel::Exact
            )
            .unwrap()
            .is_none());
        assert_ne!(
            request_fingerprint(&t, MatchLevel::Exact),
            request_fingerprint(&t, MatchLevel::Flexible)
        );
        assert!(!cached_direct_allowed(
            &s,
            &t,
            &c,
            MatchLevel::Exact,
            Default::default()
        ));
        assert_eq!(t.title, "Song");
    }
    #[test]
    fn scoped_profile_alias_keeps_added_ensemble_credit_as_unresolved_metadata() {
        let (_dir, s) = store();
        s.set_provider_cache("artists.profile.musicbrainz","612d1573-bdea-4657-bfc9-f78593c9ab09",&json!({"id":"612d1573-bdea-4657-bfc9-f78593c9ab09","name":"Lakis Halkias","aliases":[{"name":"Lakis Chalkias"}]}),3600).unwrap();
        let t = Track {
            title: "To Miroloi Tis Manas".into(),
            artist: "Lakis Chalkias".into(),
            duration_seconds: Some(127.626),
            ..request()
        };
        let c = Candidate {
            id: "monochrome:177409920331984896".into(),
            provider: "monochrome".into(),
            title: t.title.clone(),
            duration_seconds: Some(127.626),
            source_metadata: Some(
                json!({"provider":"monochrome","trackId":"177409920331984896","catalogTitle":t.title,"artistNames":["Lakis Halkias"]}),
            ),
            ..Candidate::default()
        };
        let single_credit = assessment(
            &s,
            &t,
            &[],
            &[],
            None,
            &c,
            MatchLevel::Balanced,
            MatchStage::Resolved,
        );
        assert_eq!(single_credit.action, MatchAction::Accept);
        let alias_evidence = single_credit
            .evidence
            .as_ref()
            .unwrap()
            .scoped_artist_name_alias
            .as_ref()
            .unwrap();
        assert_eq!(alias_evidence.requested_name, "Lakis Chalkias");
        assert_eq!(alias_evidence.candidate_primary_name, "Lakis Halkias");
        assert_eq!(
            alias_evidence.musicbrainz_artist_id,
            "612d1573-bdea-4657-bfc9-f78593c9ab09"
        );
        assert_eq!(single_credit.proof_strength, ProofStrength::MetadataOnly);
        let added_ensemble = Candidate {
            source_metadata: Some(
                json!({"provider":"monochrome","trackId":"177409920331984896","catalogTitle":t.title,"artistNames":["Lakis Halkias","Dimotiko Paradosiako Sygrotima Elatos"]}),
            ),
            ..c.clone()
        };
        for (level, expected_action) in [
            (MatchLevel::Exact, MatchAction::Inspect),
            (MatchLevel::Balanced, MatchAction::Enrich),
            (MatchLevel::Flexible, MatchAction::Accept),
        ] {
            let checked = assessment(
                &s,
                &t,
                &[],
                &[],
                None,
                &added_ensemble,
                level,
                MatchStage::Resolved,
            );
            assert_eq!(checked.action, expected_action, "{level:?}: {checked:?}");
            assert_eq!(
                checked.relationship,
                MatchRelationship::Probable,
                "{level:?}: {checked:?}"
            );
            assert!(
                checked
                    .evidence
                    .as_ref()
                    .unwrap()
                    .scoped_artist_name_alias
                    .is_some(),
                "{level:?}: {checked:?}"
            );
            assert_eq!(checked.proof_strength, ProofStrength::MetadataOnly);
            assert!(checked
                .evidence
                .as_ref()
                .unwrap()
                .extra_performers
                .contains(&"dimotiko paradosiako sygrotima elatos".to_owned()));
        }
        assert_eq!(
            assessment(
                &s,
                &t,
                &[],
                &[],
                None,
                &c,
                MatchLevel::Exact,
                MatchStage::Resolved
            )
            .action,
            MatchAction::Inspect
        );
        assert_eq!(t.artist, "Lakis Chalkias");
    }
    #[test]
    fn resolved_assessment_trace_emits_rejected_decision_without_raw_metadata() {
        use std::sync::{Arc, Mutex};

        let (_dir, store) = store();
        let events = Arc::new(Mutex::new(Vec::<Value>::new()));
        let captured = Arc::clone(&events);
        let trace = super::super::SourceTrace::new(None, None, None)
            .with_test_sink(Arc::new(move |event| captured.lock().unwrap().push(event)));
        let mut candidate = candidate();
        let mismatched_audio = audio("Private Candidate Title", json!(["Private Artist"]));
        let result = verify_with_discogs_credit_variant_and_options_traced(
            &request(),
            &[],
            &[],
            None,
            &mut candidate,
            &mismatched_audio,
            true,
            MatchLevel::Balanced,
            &store,
            None,
            crate::recording_match::FlexibleMatchingOptions::default(),
            Some(&trace),
        );
        assert!(
            result.is_none(),
            "the conflicting identity must stay rejected"
        );

        let events = events.lock().unwrap();
        let assessment = events
            .iter()
            .find(|event| event["phase"] == "resolved_recording_assessment")
            .expect("the exact rejected assessment is traced");
        assert_eq!(assessment["details"]["sharedAction"], "reject");
        assert_eq!(
            assessment["details"]["sharedDimensions"]["title"],
            "conflict"
        );
        assert_eq!(
            assessment["details"]["sharedDimensions"]["artists"],
            "conflict"
        );
        assert!(assessment["details"]["sharedReasons"].is_array());
        let encoded = serde_json::to_string(assessment).unwrap();
        assert!(!encoded.contains("Private Candidate Title"));
        assert!(!encoded.contains("Private Artist"));
        assert!(assessment["details"].get("candidateTitle").is_none());
        assert!(assessment["details"].get("artist").is_none());
    }
}

const LOCATORS: &str = crate::storage::PLAYBACK_LOCATOR_CACHE_NAMESPACE;
pub fn locator(
    store: &Store,
    track: &Track,
    key: &str,
    provider: &str,
) -> Option<crate::storage::VerifiedPlaybackSource> {
    let value = store
        .get_provider_cache(LOCATORS, &format!("{key}:{provider}"))
        .ok()??;
    let level: MatchLevel = serde_json::from_value(value["matchingLevel"].clone()).ok()?;
    if value["schemaVersion"].as_u64() != Some(2)
        || value["evaluatorVersion"].as_str() != Some(VERSION)
        || value["requestFingerprint"].as_str() != Some(key)
        || request_fingerprint(track, level).as_deref() != Some(key)
        || value["provider"].as_str() != Some(provider)
        || !value["proof"].is_object()
    {
        return None;
    }
    let source = crate::storage::VerifiedPlaybackSource {
        provider: provider.into(),
        provider_id: value["providerId"].as_str()?.into(),
        permanent_url: value["permanentUrl"].as_str()?.into(),
        verification_proof: Some(value["proof"].clone()),
    };
    remembered_candidate(track, &source)?;
    Some(source)
}
pub fn save_locator(
    store: &Store,
    track: &Track,
    key: &str,
    provider: &str,
    id: &str,
    url: &str,
    proof: &Value,
) {
    let Some(level) = [
        MatchLevel::Exact,
        MatchLevel::Balanced,
        MatchLevel::Flexible,
    ]
    .into_iter()
    .find(|level| request_fingerprint(track, *level).as_deref() == Some(key)) else {
        return;
    };
    let source = crate::storage::VerifiedPlaybackSource {
        provider: provider.to_owned(),
        provider_id: id.to_owned(),
        permanent_url: url.to_owned(),
        verification_proof: Some(proof.clone()),
    };
    if !proof.is_object() || remembered_candidate(track, &source).is_none() {
        return;
    }
    let _ = store.set_retained_playback_locator(
        &format!("{key}:{provider}"),
        &json!({"schemaVersion":2,"evaluatorVersion":VERSION,"matchingLevel":level,"requestFingerprint":key,
            "provider":provider,"providerId":id,"permanentUrl":url,"proof":proof}),
    );
}
pub fn locator_with_options(
    store: &Store,
    track: &Track,
    key: &str,
    provider: &str,
    level: MatchLevel,
    options: crate::recording_match::FlexibleMatchingOptions,
) -> Option<crate::storage::VerifiedPlaybackSource> {
    if request_fingerprint_with_options(track, level, options).as_deref() != Some(key) {
        return None;
    }
    let value = store
        .get_provider_cache(LOCATORS, &format!("{key}:{provider}"))
        .ok()??;
    if level != MatchLevel::Flexible && value["schemaVersion"].as_u64() == Some(2) {
        return locator(store, track, key, provider);
    }
    if value["schemaVersion"].as_u64() != Some(3)
        || value["evaluatorVersion"].as_str() != Some(VERSION)
        || value["requestFingerprint"].as_str() != Some(key)
        || value["provider"].as_str() != Some(provider)
        || value["matchingLevel"] != json!(level)
        || value["flexibleOptions"] != json!(options)
        || !value["proof"].is_object()
    {
        return None;
    }
    let source = crate::storage::VerifiedPlaybackSource {
        provider: provider.into(),
        provider_id: value["providerId"].as_str()?.into(),
        permanent_url: value["permanentUrl"].as_str()?.into(),
        verification_proof: Some(value["proof"].clone()),
    };
    remembered_candidate(track, &source)?;
    Some(source)
}
pub fn save_locator_with_options(
    store: &Store,
    track: &Track,
    key: &str,
    provider: &str,
    id: &str,
    url: &str,
    proof: &Value,
    level: MatchLevel,
    options: crate::recording_match::FlexibleMatchingOptions,
) {
    if request_fingerprint_with_options(track, level, options).as_deref() != Some(key) {
        return;
    }
    let source = crate::storage::VerifiedPlaybackSource {
        provider: provider.into(),
        provider_id: id.into(),
        permanent_url: url.into(),
        verification_proof: Some(proof.clone()),
    };
    if !proof.is_object() || remembered_candidate(track, &source).is_none() {
        return;
    }
    let _ = store.set_retained_playback_locator(&format!("{key}:{provider}"), &json!({"schemaVersion":3,"evaluatorVersion":VERSION,"matchingLevel":level,"flexibleOptions":options,"requestFingerprint":key,"provider":provider,"providerId":id,"permanentUrl":url,"proof":proof}));
}
pub fn invalidate_locator(store: &Store, track: &Track, key: &str, provider: &str, id: &str) {
    let _ = store.set_provider_cache(LOCATORS, &format!("{key}:{provider}"), &Value::Null, 0);
    if let Some(legacy) = recording_identity_fingerprint(track) {
        let _ = store.invalidate_verified_playback_source(&track.id, &legacy, provider, id);
    }
}

#[cfg(test)]
mod retained_locator_tests {
    use super::*;
    fn request() -> Track {
        Track {
            id: "fixture:song".into(),
            provider: "fixture".into(),
            provider_id: "song".into(),
            title: "Song".into(),
            artist: "Artist".into(),
            duration_seconds: Some(200.),
            ..Default::default()
        }
    }
    fn write(store: &Store, track: &Track, level: MatchLevel) -> String {
        let key = request_fingerprint(track, level).unwrap();
        save_locator(
            store,
            track,
            &key,
            "youtube",
            "abcdefghijk",
            "https://www.youtube.com/watch?v=abcdefghijk",
            &json!({"version":1,"kind":"recording"}),
        );
        key
    }
    #[test]
    fn flexible_locator_is_bound_to_all_options() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("locator.sqlite")).unwrap();
        let track = request();
        let options = crate::recording_match::FlexibleMatchingOptions::default();
        let key = request_fingerprint_with_options(&track, MatchLevel::Flexible, options).unwrap();
        save_locator_with_options(
            &store,
            &track,
            &key,
            "youtube",
            "abcdefghijk",
            "https://www.youtube.com/watch?v=abcdefghijk",
            &json!({"version":1,"kind":"recording"}),
            MatchLevel::Flexible,
            options,
        );
        assert!(locator_with_options(
            &store,
            &track,
            &key,
            "youtube",
            MatchLevel::Flexible,
            options
        )
        .is_some());
        let narrowed = crate::recording_match::FlexibleMatchingOptions {
            allow_other_releases: false,
            ..options
        };
        assert!(locator_with_options(
            &store,
            &track,
            &key,
            "youtube",
            MatchLevel::Flexible,
            narrowed
        )
        .is_none());
        let other =
            request_fingerprint_with_options(&track, MatchLevel::Flexible, narrowed).unwrap();
        assert!(locator_with_options(
            &store,
            &track,
            &other,
            "youtube",
            MatchLevel::Flexible,
            narrowed
        )
        .is_none());
    }
    #[test]
    fn locator_roundtrip_survives_restart_without_becoming_a_direct_acceptance() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("locator.sqlite");
        let store = crate::test_support::open_store(&path).unwrap();
        let track = request();
        let key = write(&store, &track, MatchLevel::Balanced);
        let stored = store
            .get_provider_cache(LOCATORS, &format!("{key}:youtube"))
            .unwrap()
            .unwrap();
        assert_eq!(stored["schemaVersion"], 2);
        assert_eq!(stored["evaluatorVersion"], VERSION);
        assert_eq!(stored["matchingLevel"], json!(MatchLevel::Balanced));
        drop(store);
        let reopened = crate::test_support::open_store(&path).unwrap();
        let source = locator(&reopened, &track, &key, "youtube").unwrap();
        assert_eq!(source.provider_id, "abcdefghijk");
        let mut candidate = remembered_candidate(&track, &source).unwrap();
        restore_evidence(&reopened, &track, &mut candidate, MatchLevel::Balanced);
        assert!(!cached_direct_allowed(
            &reopened,
            &track,
            &candidate,
            MatchLevel::Balanced,
            Default::default(),
        ));
        // A source locator locates an extraction; it never invents missing
        // performer evidence or carries a resolved-stream acceptance.
        assert_ne!(
            crate::recording_match::assess(
                &track,
                &candidate,
                MatchLevel::Balanced,
                MatchStage::Resolved
            )
            .action,
            MatchAction::Accept
        );
        invalidate_locator(&reopened, &track, &key, "youtube", "abcdefghijk");
        assert!(locator(&reopened, &track, &key, "youtube").is_none());
    }
    #[test]
    fn locator_policy_evaluator_and_request_binding_cannot_be_relabelled() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("locator.sqlite")).unwrap();
        let track = request();
        let flexible = write(&store, &track, MatchLevel::Flexible);
        let exact = request_fingerprint(&track, MatchLevel::Exact).unwrap();
        assert!(locator(&store, &track, &flexible, "youtube").is_some());
        assert!(locator(&store, &track, &exact, "youtube").is_none());
        let original = store
            .get_provider_cache(LOCATORS, &format!("{flexible}:youtube"))
            .unwrap()
            .unwrap();
        let mut relabelled = original.clone();
        relabelled["requestFingerprint"] = json!(exact);
        store
            .set_retained_playback_locator(&format!("{exact}:youtube"), &relabelled)
            .unwrap();
        assert!(locator(&store, &track, &exact, "youtube").is_none());
        for (field, value) in [
            ("evaluatorVersion", json!("obsolete")),
            ("schemaVersion", json!(1)),
            ("matchingLevel", json!(MatchLevel::Exact)),
            ("provider", json!("soundcloud")),
            ("proof", Value::Null),
        ] {
            let mut changed = original.clone();
            changed[field] = value;
            store
                .set_retained_playback_locator(&format!("{flexible}:youtube"), &changed)
                .unwrap();
            assert!(
                locator(&store, &track, &flexible, "youtube").is_none(),
                "{field}"
            );
        }
        store
            .set_retained_playback_locator(&format!("{flexible}:youtube"), &original)
            .unwrap();
        let mut edited = track.clone();
        edited.provenance = json!({"remoteCatalog":{"isrc":"USAAA2400001"}});
        assert!(locator(&store, &edited, &flexible, "youtube").is_none());
        let mut edited = track.clone();
        edited.title = "Other Song".into();
        assert!(locator(&store, &edited, &flexible, "youtube").is_none());
    }
    #[test]
    fn locator_writer_rejects_invalid_source_and_stale_request_fingerprints() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("locator.sqlite")).unwrap();
        let track = request();
        let key = request_fingerprint(&track, MatchLevel::Balanced).unwrap();
        let proof = json!({"version":1,"kind":"recording"});
        save_locator(
            &store,
            &track,
            &key,
            "youtube",
            "abcdefghijk",
            "https://www.youtube.com/watch?v=other_id123",
            &proof,
        );
        assert!(locator(&store, &track, &key, "youtube").is_none());
        let mut edited = track.clone();
        edited.artist = "Other Artist".into();
        save_locator(
            &store,
            &edited,
            &key,
            "youtube",
            "abcdefghijk",
            "https://www.youtube.com/watch?v=abcdefghijk",
            &proof,
        );
        assert!(store
            .get_provider_cache(LOCATORS, &format!("{key}:youtube"))
            .unwrap()
            .is_none());
    }

    #[test]
    fn mi_gente_soundcloud_credit_receipt_distinguishes_provider_fields_without_affecting_decision()
    {
        let track = Track {
            artist: "UNIBĀL".into(),
            title: "Mi Gente (Extended Mix)".into(),
            version: Some("Extended Mix".into()),
            duration_seconds: Some(307.0),
            ..Track::default()
        };
        for (structured, uploader, title, runtime, origin, expected_origin) in [
            (
                "UNIBĀL",
                "Label",
                "Mi Gente (Extended Mix)",
                306.9,
                "ytDlpFullInfo",
                "fullExtractor",
            ),
            (
                "",
                "UNIBĀL",
                "Mi Gente (Extended Mix)",
                306.9,
                "ytDlpFullInfo",
                "fullExtractor",
            ),
            (
                "",
                "Other",
                "Mi Gente (Extended Mix)",
                306.9,
                "ytDlpCandidateMetadata",
                "candidateExtractor",
            ),
            (
                "UNIBĀL",
                "Other",
                "Mi Gente (Radio Edit)",
                180.0,
                "private-canary",
                "other",
            ),
        ] {
            let candidate = Candidate {
                provider: "soundcloud".into(),
                title: title.into(),
                uploader: Some(uploader.into()),
                duration_seconds: Some(runtime),
                source_metadata: Some(json!({
                    "artist":structured, "sourceMetadataOrigin":origin, "private":"private-canary",
                })),
                ..Candidate::default()
            };
            for level in [
                MatchLevel::Flexible,
                MatchLevel::Balanced,
                MatchLevel::Exact,
            ] {
                let assessment =
                    crate::recording_match::assess(&track, &candidate, level, MatchStage::Resolved);
                let details = crate::playback_diagnostics::sanitize_details(
                    soundcloud_credit_details(&track, &candidate, &assessment),
                );
                assert_eq!(details["creditEvidenceOrigin"], expected_origin);
                assert_eq!(
                    details["structuredArtistMatches"],
                    structured == track.artist
                );
                assert_eq!(details["uploaderMatches"], uploader == track.artist);
                assert_eq!(details["sharedAction"], json!(assessment.action));
                if runtime == 180.0 {
                    assert_ne!(assessment.action, MatchAction::Accept);
                }
                assert_eq!(details["sharedDimensions"], json!(assessment.dimensions));
                assert_eq!(details["resolvedDuration"], runtime);
                assert!(!json!(details).to_string().contains("private-canary"));
            }
        }
    }

    #[test]
    fn s2_topic_credit_superset_returns_proof_kind_and_records_incomplete_parsing_sources() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            crate::test_support::open_store(&directory.path().join("superset.sqlite")).unwrap();
        let track = Track {
            id: "spotify:bel-ami-proof-fixture".into(),
            provider: "spotify".into(),
            provider_id: "bel-ami-proof-fixture".into(),
            artist: "Lamomali".into(),
            title: "Bel ami".into(),
            album: Some("Bel ami".into()),
            duration_seconds: Some(228.001),
            provenance: json!({
                "artistCredits": "malformed-string-not-array"
            }),
            ..Track::default()
        };
        let artists = [
            "Lamomali",
            "-M-",
            "Fatoumata Diawara",
            "Toumani Diabaté",
            "Balla Diabaté",
        ];
        let mut candidate = Candidate {
            id: "youtube:sgmPxoES4r8".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=sgmPxoES4r8".into(),
            title: "Bel ami".into(),
            uploader: Some("Lamomali - Topic".into()),
            duration_seconds: Some(228.0),
            ..Candidate::default()
        };
        let audio = acquisition::PreviewAudio {
            provider_session: None,
            url: "https://example.invalid/stream".into(),
            mime_type: "audio/mp4".into(),
            codec: None,
            bitrate_kbps: None,
            duration_seconds: Some(228.0),
            selected_format_id: None,
            selected_format_has_video: false,
            resolved_title: Some("Bel ami".into()),
            resolved_provider_id: Some("sgmPxoES4r8".into()),
            chapters: None,
            expected_content_length: None,
            headers: Vec::new(),
            source_metadata: Some(json!({
                "provider": "youtube",
                "resolvedProviderId": "sgmPxoES4r8",
                "sourceMetadataOrigin": "ytDlpFullInfo",
                "channel": "Lamomali - Topic",
                "channelId": "UCaZGksbpcGaap9KaMHyqgLQ",
                "track": "Bel ami",
                "artist": artists.join(", "),
                "artists": artists,
                "duration": 228.0,
            })),
        };

        assert!(verify_with_discogs_credit_variant_and_options(
            &track,
            &[],
            &[],
            None,
            &mut candidate.clone(),
            &audio,
            true,
            MatchLevel::Exact,
            &store,
            None,
            Default::default(),
        )
        .is_none());

        let missing_primary = Track {
            artist: "Lamomali, -M-".into(),
            ..track.clone()
        };
        let mut incomplete_audio = audio.clone();
        let metadata = incomplete_audio.source_metadata.as_mut().unwrap();
        let remaining_artists = [
            "Lamomali",
            "Fatoumata Diawara",
            "Toumani Diabaté",
            "Balla Diabaté",
        ];
        metadata["artist"] = json!(remaining_artists.join(", "));
        metadata["artists"] = json!(remaining_artists);
        for level in [MatchLevel::Balanced, MatchLevel::Flexible] {
            assert!(
                verify_with_discogs_credit_variant_and_options(
                    &missing_primary,
                    &[],
                    &[],
                    None,
                    &mut candidate.clone(),
                    &incomplete_audio,
                    true,
                    level,
                    &store,
                    None,
                    Default::default(),
                )
                .is_none(),
                "{level:?}: a missing primary performer must not produce playback proof"
            );
        }

        let proof = verify_with_discogs_credit_variant_and_options(
            &track,
            &[],
            &[],
            None,
            &mut candidate,
            &audio,
            true,
            MatchLevel::Flexible,
            &store,
            None,
            Default::default(),
        )
        .expect("Topic credit superset verifies in Flexible");
        assert_eq!(proof.kind, RecordingProofKind::TopicCreditSuperset);
        assert_eq!(proof.diagnostic_label(), "topic_credit_superset");

        let assessment = crate::recording_match::assess(
            &track,
            &candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
        );
        let details = resolved_assessment_diagnostic_details(&assessment);
        assert_eq!(
            details["incompleteParsingSources"],
            json!(["request:provenance.artistCredits"])
        );
    }

    #[test]
    fn s8_orders_accepted_candidates_by_gate_uploader_runtime_and_version_deterministically() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&dir.path().join("s8-order.sqlite")).unwrap();
        let request = Track {
            id: "catalog:bel-ami".into(),
            provider: "musicbrainz".into(),
            provider_id: "bel-ami".into(),
            artist: "Lamomali".into(),
            title: "Bel ami".into(),
            album: Some("Lamomali".into()),
            duration_seconds: Some(228.0),
            provenance: json!({
                "catalog": {
                    "verified": true,
                    "provider": "musicbrainz",
                    "artistCount": 1,
                    "artists": [{"name": "Lamomali"}]
                }
            }),
            ..Track::default()
        };

        let make_gate = |path, relationship, action| CandidateGateResult {
            path,
            artist_alias_lookahead: false,
            shared: SharedEvidenceRank {
                relationship,
                action,
                proof_strength: ProofStrength::MetadataOnly,
                ambiguity_count: 0,
                alternative_category: 0,
            },
        };
        let policy_probable = make_gate(
            CandidateGatePath::PolicyProbable,
            MatchRelationship::Probable,
            MatchAction::Inspect,
        );
        let policy_inspect = make_gate(
            CandidateGatePath::PolicyInspect,
            MatchRelationship::Unresolved,
            MatchAction::Inspect,
        );
        let policy_alt = make_gate(
            CandidateGatePath::PolicyAlternative,
            MatchRelationship::Alternative,
            MatchAction::Inspect,
        );

        let topic = Candidate {
            id: "youtube:sgmPxoES4r8".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=sgmPxoES4r8".into(),
            title: "Bel ami".into(),
            uploader: Some("Lamomali - Topic".into()),
            duration_seconds: Some(229.0),
            source_metadata: Some(json!({
                "provider": "youtube",
                "resolvedProviderId": "sgmPxoES4r8",
                "sourceMetadataOrigin": "ytDlpFullInfo",
                "channel": "Lamomali - Topic",
                "track": "Bel ami",
                "artist": "Lamomali",
                "album": "Lamomali",
                "duration": 229.0
            })),
            ..Candidate::default()
        };
        // Even with preferred album locator metadata attached, a policy_inspect
        // "(Live 2025)" candidate must rank strictly after policy_probable Topic.
        let live_2025 = Candidate {
            id: "youtube:HjU4nGa-qnU".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=HjU4nGa-qnU".into(),
            title: "Bel ami (Live 2025)".into(),
            uploader: Some("Concert Uploads".into()),
            duration_seconds: Some(238.0),
            source_metadata: Some(json!({
                "provider": "youtube",
                "playbackMusicCatalogCandidate": true,
                "catalogTitle": "Bel ami",
                "catalogAlbum": "Lamomali",
                "catalogRequestedAlbum": "Lamomali",
                "catalogRequestedDurationSeconds": 228.0,
                "duration": 238.0
            })),
            ..Candidate::default()
        };
        assert!(
            priority(&request, &topic, policy_probable, MatchLevel::Flexible)
                < priority(&request, &live_2025, policy_inspect, MatchLevel::Flexible)
        );
        assert!(
            priority(&request, &live_2025, policy_inspect, MatchLevel::Flexible)
                < priority(&request, &live_2025, policy_alt, MatchLevel::Flexible)
        );
        assert_eq!(
            candidate_order_reason(&request, &topic, policy_probable),
            "policy_probable_topic"
        );
        assert_eq!(
            candidate_order_reason(&request, &live_2025, policy_inspect),
            "policy_inspect_version_conflict"
        );

        // Within the same gate class: Topic/verified -> runtime agree -> plain over versioned -> ordinal.
        let verified_artist = Candidate {
            id: "youtube:verified01".into(),
            provider: "youtube".into(),
            title: "Bel ami".into(),
            uploader: Some("Lamomali".into()),
            duration_seconds: Some(228.0),
            source_metadata: Some(json!({
                "provider": "youtube",
                "sourceMetadataOrigin": "ytDlpFullInfo",
                "resolvedProviderId": "verified01",
                "channel": "Lamomali",
                "channelIsVerified": true,
                "duration": 228.0
            })),
            ..Candidate::default()
        };
        let other_plain = Candidate {
            id: "youtube:otherplain".into(),
            provider: "youtube".into(),
            title: "Bel ami".into(),
            uploader: Some("Fan Channel".into()),
            duration_seconds: Some(228.0),
            ..Candidate::default()
        };
        let other_runtime_conflict = Candidate {
            id: "youtube:otherlong1".into(),
            provider: "youtube".into(),
            title: "Bel ami".into(),
            uploader: Some("Fan Channel".into()),
            duration_seconds: Some(250.0),
            ..Candidate::default()
        };
        let other_live = Candidate {
            id: "youtube:otherlive1".into(),
            provider: "youtube".into(),
            title: "Bel ami (Live 2025)".into(),
            uploader: Some("Fan Channel".into()),
            duration_seconds: Some(228.0),
            ..Candidate::default()
        };
        let rank_inspect =
            |c: &Candidate| priority(&request, c, policy_inspect, MatchLevel::Balanced);
        assert!(rank_inspect(&topic) < rank_inspect(&verified_artist));
        assert!(rank_inspect(&verified_artist) < rank_inspect(&other_plain));
        assert!(rank_inspect(&other_plain) < rank_inspect(&other_live));
        assert!(rank_inspect(&other_live) < rank_inspect(&other_runtime_conflict));

        // Gate behavior for Bel ami: Topic candidate earns TopicCreditSuperset/proof in Flexible.
        let _ = store;
    }

    const MARION_TITLE: &str = "Marion's Theme (From \"Raiders of the Lost Ark\" / Live at Walt Disney Concert Hall, Los Angeles / 2019)";
    const MARION_FLAT_TITLE: &str = "Marion's Theme (From \"Raiders of the Lost Ark\" / Live at Walt Disney Concert Hall, Los Angeles...";

    fn marion_request() -> Track {
        Track {
            id: "deezer:4364601611".into(),
            provider: "deezer".into(),
            provider_id: "4364601611".into(),
            artist: "Los Angeles Philharmonic".into(),
            title: MARION_TITLE.into(),
            version: Some(
                "(From \"Raiders of the Lost Ark\" / Live at Walt Disney Concert Hall, Los Angeles / 2019)"
                    .into(),
            ),
            duration_seconds: Some(251.0),
            ..Track::default()
        }
    }

    fn marion_flat(title: &str, duration: f64) -> Candidate {
        Candidate {
            id: "youtube:Q71-WZ5IG7Y".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=Q71-WZ5IG7Y".into(),
            title: title.into(),
            uploader: Some("Los Angeles Philharmonic".into()),
            duration_seconds: Some(duration),
            ..Candidate::default()
        }
    }

    fn title_conflict_rejection(
        reasons: Vec<crate::recording_match::MatchReason>,
    ) -> MatchAssessment {
        use crate::recording_match::{MatchDimensions, MatchReason};
        let mut all = vec![MatchReason::TitleConflict];
        all.extend(reasons);
        MatchAssessment {
            relationship: MatchRelationship::Unresolved,
            action: MatchAction::Reject,
            alternative_kind: None,
            reasons: all,
            dimensions: MatchDimensions {
                title: Comparison::Conflict,
                artists: Comparison::Unknown,
                guests: Comparison::Unknown,
                version: Comparison::Unknown,
                runtime: Comparison::Agree,
                isrc: Comparison::Unknown,
                work: Comparison::Unknown,
            },
            proof_strength: ProofStrength::MetadataOnly,
            evidence: None,
            playback_only: false,
        }
    }

    #[test]
    fn exact_caption_boundaries_are_inspection_leads_not_recording_proof() {
        let request = Track {
            title: "Águas de Março".into(),
            artist: "João Gilberto".into(),
            duration_seconds: Some(323.657),
            ..Track::default()
        };
        let candidate = |title: &str, duration| Candidate {
            provider: "youtube".into(),
            id: "youtube:caption-fixture".into(),
            title: title.into(),
            duration_seconds: Some(duration),
            ..Candidate::default()
        };
        for title in [
            "ÁGUAS DE MARÇO - JOÃO GILBERTO",
            "João Gilberto / 01- Águas de Março",
        ] {
            let row = candidate(title, 324.0);
            let search =
                recording_match::assess(&request, &row, MatchLevel::Balanced, MatchStage::Search);
            let gate = candidate_gate_result(&search, &request, &row);
            assert_eq!(gate.path, CandidateGatePath::PolicyInspect, "{search:?}");
            assert_eq!(gate.shared.relationship, MatchRelationship::Unresolved);
            assert_eq!(gate.shared.proof_strength, ProofStrength::MetadataOnly);
            let resolved =
                recording_match::assess(&request, &row, MatchLevel::Balanced, MatchStage::Resolved);
            assert_ne!(resolved.action, MatchAction::Accept, "{resolved:?}");
        }
        let rejection = title_conflict_rejection(vec![]);
        for (title, duration) in [
            ("Águas de Março - Another Artist", 324.0),
            ("Águas de Março - João Gilberto feat. Another Artist", 324.0),
            ("João Gilberto / 01- Águas de Março (Live)", 324.0),
            ("Águas de Março (Tokyo 2006) - João Gilberto", 261.0),
            ("Águas de Março - João Gilberto", 263.0),
            ("João Gilberto / 00- Águas de Março", 324.0),
            ("João Gilberto / 01- Águas de Março Guitar Lesson", 324.0),
        ] {
            assert_eq!(
                candidate_gate_result(&rejection, &request, &candidate(title, duration)).path,
                CandidateGatePath::Rejected,
                "{title}"
            );
        }
        for conflict in [
            recording_match::MatchReason::VersionConflict,
            recording_match::MatchReason::ArtistConflict,
            recording_match::MatchReason::IsrcConflict,
        ] {
            assert_eq!(
                candidate_gate_result(
                    &title_conflict_rejection(vec![conflict]),
                    &request,
                    &candidate("Águas de Março - João Gilberto", 324.0)
                )
                .path,
                CandidateGatePath::Rejected
            );
        }
    }

    #[test]
    fn truncated_title_lead_admits_only_long_agreeing_prefixes() {
        let request = marion_request();
        let rejection = title_conflict_rejection(vec![]);
        let gate = |candidate: &Candidate| candidate_gate_result(&rejection, &request, candidate);

        let lead = gate(&marion_flat(MARION_FLAT_TITLE, 252.0));
        assert_eq!(lead.path, CandidateGatePath::PolicyInspect);
        assert_eq!(lead.shared.action, MatchAction::Inspect);
        assert_eq!(lead.shared.relationship, MatchRelationship::Unresolved);
        assert_eq!(lead.shared.proof_strength, ProofStrength::MetadataOnly);
        assert!(!lead.artist_alias_lookahead);

        // The single ellipsis character, curly quotes and case fold the same way.
        let folded = MARION_FLAT_TITLE
            .replace("...", "\u{2026}")
            .replace('\'', "\u{2019}")
            .replace('"', "\u{201c}")
            .to_uppercase();
        assert_eq!(
            gate(&marion_flat(&folded, 252.0)).path,
            CandidateGatePath::PolicyInspect
        );

        // Different venue: the visible text is not a prefix of the request.
        let bowl = MARION_FLAT_TITLE.replace("Walt Disney Concert Hall", "Hollywood Bowl");
        assert_eq!(
            gate(&marion_flat(&bowl, 252.0)).path,
            CandidateGatePath::Rejected
        );
        let wrong_lead = format!("Wrong performance {MARION_FLAT_TITLE}");
        assert_eq!(
            gate(&marion_flat(&wrong_lead, 252.0)).path,
            CandidateGatePath::Rejected
        );
        // Prefix shorter than 64 folded characters.
        assert_eq!(
            gate(&marion_flat(
                "Marion's Theme (From \"Raiders of the Lost Ark\" / Live...",
                252.0
            ))
            .path,
            CandidateGatePath::Rejected
        );
        // Runtime outside the shared tolerance.
        assert_eq!(
            gate(&marion_flat(MARION_FLAT_TITLE, 305.0)).path,
            CandidateGatePath::Rejected
        );
        assert_eq!(
            gate(&Candidate {
                duration_seconds: None,
                ..marion_flat(MARION_FLAT_TITLE, 252.0)
            })
            .path,
            CandidateGatePath::Rejected
        );
        // Not truncated: the complete title is never a lead.
        assert_eq!(
            gate(&marion_flat(MARION_TITLE, 252.0)).path,
            CandidateGatePath::Rejected
        );
        // Only YouTube display titles are truncated this way.
        assert_eq!(
            gate(&Candidate {
                provider: "soundcloud".into(),
                id: "soundcloud:1".into(),
                ..marion_flat(MARION_FLAT_TITLE, 252.0)
            })
            .path,
            CandidateGatePath::Rejected
        );
        // Any other conflict keeps the row rejected.
        for reason in [
            crate::recording_match::MatchReason::ArtistConflict,
            crate::recording_match::MatchReason::RuntimeConflict,
            crate::recording_match::MatchReason::VersionConflict,
            crate::recording_match::MatchReason::IsrcConflict,
        ] {
            let other = title_conflict_rejection(vec![reason]);
            assert_eq!(
                candidate_gate_result(&other, &request, &marion_flat(MARION_FLAT_TITLE, 252.0))
                    .path,
                CandidateGatePath::Rejected
            );
        }
        // An assessment that is not a title-conflict rejection is unchanged.
        let mut no_title_conflict = title_conflict_rejection(vec![]);
        no_title_conflict.reasons = vec![crate::recording_match::MatchReason::InsufficientEvidence];
        assert_eq!(
            candidate_gate_result(
                &no_title_conflict,
                &request,
                &marion_flat(MARION_FLAT_TITLE, 252.0)
            )
            .path,
            CandidateGatePath::Rejected
        );
    }

    #[test]
    fn truncated_title_lead_in_shared_evaluator_and_other_uploads() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&directory.path().join("library.db")).unwrap();
        let request = marion_request();
        let path = |candidate: &Candidate| {
            evaluate(
                &request,
                &[],
                &[],
                None,
                candidate,
                MatchLevel::Balanced,
                &store,
            )
            .path
        };
        assert_eq!(
            path(&marion_flat(MARION_FLAT_TITLE, 252.0)),
            CandidateGatePath::PolicyInspect
        );
        assert_eq!(
            path(&marion_flat(MARION_FLAT_TITLE, 305.0)),
            CandidateGatePath::Rejected
        );
        let other = |id: &str, title: &str, channel: &str, duration: f64| Candidate {
            id: format!("youtube:{id}"),
            uploader: Some(channel.into()),
            ..marion_flat(title, duration)
        };
        for candidate in [
            other(
                "16eoHSvJupU",
                "Marion's Theme (From \"Indiana Jones and the Raiders of the Lost Ark\")",
                "Berliner Philharmoniker",
                245.0,
            ),
            other(
                "1kGXwRrEQJA",
                "Marion's Theme (From \"Raiders of the Lost Ark\")",
                "Wiener Philharmoniker",
                242.0,
            ),
            other(
                "qYCI04ZJsoM",
                "Marion's Theme (From \"Raiders of the Lost Ark\" / Live at Hollywood Bowl...",
                "Hollywood Bowl",
                221.0,
            ),
        ] {
            assert_eq!(
                path(&candidate),
                CandidateGatePath::Rejected,
                "{}",
                candidate.id
            );
        }
    }

    const HAUSER_TITLE: &str = "Marion's Theme (from \"Raiders of the Lost Ark\")";

    fn hauser_request() -> Track {
        Track {
            id: "deezer:3356874201".into(),
            provider: "deezer".into(),
            provider_id: "3356874201".into(),
            artist: "Stjepan Hauser".into(),
            title: HAUSER_TITLE.into(),
            album: Some("Cinema".into()),
            duration_seconds: Some(246.0),
            isrc: Some("USQX92502433".into()),
            ..Track::default()
        }
    }

    fn hauser_flat(uploader: &str, duration: f64) -> Candidate {
        acquisition::candidate_from_json(
            &json!({"id":"7uIDR-fyH_4","title":HAUSER_TITLE,"uploader":uploader,
                "channel":uploader,"artist":uploader,"duration":duration}),
            "youtube",
        )
    }

    fn hauser_info(artists: Value, album: &str, generated: bool, duration: f64) -> Value {
        let description = if generated {
            format!("Provided to YouTube by Masterworks\n\n{HAUSER_TITLE} \u{b7} HAUSER \u{b7} London Symphony Orchestra\n\n{album}\n\nAuto-generated by YouTube.")
        } else {
            "My cello cover".to_owned()
        };
        json!({
            "id":"7uIDR-fyH_4","title":HAUSER_TITLE,"track":HAUSER_TITLE,
            "album":album,"duration":duration,"artists":artists,
            "channel":"HAUSER","uploader":"HAUSER",
            "channel_id":"UC1234567890123456789012","channel_is_verified":true,
            "description":description,
            "url":"https://media.googlevideo.com/audio","acodec":"mp4a.40.2",
            "vcodec":"none","ext":"m4a","protocol":"https","format_id":"140",
        })
    }

    #[test]
    fn family_name_flat_row_becomes_a_lead_only_when_uploader_runtime_and_title_agree() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&directory.path().join("library.db")).unwrap();
        let request = hauser_request();
        let path = |request: &Track, candidate: &Candidate| {
            evaluate(
                request,
                &[],
                &[],
                None,
                candidate,
                MatchLevel::Balanced,
                &store,
            )
        };
        let lead = path(&request, &hauser_flat("HAUSER", 246.0));
        assert_ne!(lead.path, CandidateGatePath::Rejected, "{lead:?}");
        assert_ne!(lead.shared.action, MatchAction::Accept, "{lead:?}");
        for (name, rejected) in [
            (
                "another uploader",
                path(&request, &hauser_flat("Someone Else", 246.0)),
            ),
            (
                "runtime 5 s off",
                path(&request, &hauser_flat("HAUSER", 251.0)),
            ),
            (
                "two-word uploader",
                path(&request, &hauser_flat("Dominik Hauser", 246.0)),
            ),
        ] {
            assert_eq!(
                rejected.path,
                CandidateGatePath::Rejected,
                "{name}: {rejected:?}"
            );
        }
        let mut first_name = request.clone();
        first_name.artist = "Hauser Stjepan".into();
        assert_eq!(
            path(&first_name, &hauser_flat("HAUSER", 246.0)).path,
            CandidateGatePath::Rejected
        );
    }

    #[test]
    fn family_name_full_info_verifies_only_for_the_official_generated_recording() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&directory.path().join("library.db")).unwrap();
        let request = hauser_request();
        let options = crate::recording_match::FlexibleMatchingOptions::default();
        let rejection_for = |info: &Value| {
            let flat = hauser_flat("HAUSER", 246.0);
            let trace = super::super::SourceTrace::new(None, None, None);
            let mut candidate = flat.clone();
            let audio = acquisition::preview_audio_from_metadata(&candidate, info).unwrap();
            let proof = verify_with_discogs_credit_variant_and_options_traced(
                &request,
                &[],
                &[],
                None,
                &mut candidate,
                &audio,
                true,
                MatchLevel::Balanced,
                &store,
                None,
                options.clone(),
                Some(&trace),
            );
            (proof, trace.resolved_rejection(&flat.id), flat)
        };
        let good = hauser_info(
            json!(["HAUSER", "London Symphony Orchestra"]),
            "Cinema",
            true,
            246.0,
        );
        let (_, rejection, flat) = rejection_for(&good);
        let rejection = rejection.expect("resolved assessment");
        assert!(
            rejection
                .assessment
                .evidence
                .as_ref()
                .is_some_and(|evidence| evidence.stage_name_credit_match),
            "{:?}",
            rejection.assessment
        );
        assert!(crate::acoustid_verification::metadata_only_blockers(
            &rejection.assessment
        ));
        // The stage-name alias lets the AcoustID rescue confirm the same audio.
        let mut accepted = flat;
        assert!(accept_with_audio_fingerprint(
            &request,
            &mut accepted,
            rejection,
            MatchLevel::Balanced,
            None,
            "00000000-0000-4000-8000-000000000002",
            0.97,
        )
        .is_some());
        for (name, info) in [
            (
                "different album",
                hauser_info(json!(["HAUSER"]), "Another Album", true, 246.0),
            ),
            (
                "runtime 5 s off",
                hauser_info(json!(["HAUSER"]), "Cinema", true, 251.0),
            ),
            (
                "not Provided to YouTube",
                hauser_info(json!(["HAUSER"]), "Cinema", false, 246.0),
            ),
            (
                "another Hauser credited",
                hauser_info(json!(["HAUSER", "Dominik Hauser"]), "Cinema", true, 246.0),
            ),
        ] {
            let (proof, rejection, _) = rejection_for(&info);
            assert!(proof.is_none(), "{name}");
            assert!(
                !rejection.is_some_and(|r| r
                    .assessment
                    .evidence
                    .as_ref()
                    .is_some_and(|evidence| evidence.stage_name_credit_match)),
                "{name}"
            );
        }
    }

    #[test]
    fn truncated_title_lead_needs_full_info_track_and_credits() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::test_support::open_store(&directory.path().join("library.db")).unwrap();
        let request = marion_request();
        let flat = marion_flat(MARION_FLAT_TITLE, 252.0);
        let options = crate::recording_match::FlexibleMatchingOptions::default();
        let channel_id = "UC1234567890123456789012";
        // The real full info of the official upload: yt-dlp's own title is cut
        // too, while `track` and the credit line carry the whole recording title.
        let info = json!({
            "id":"Q71-WZ5IG7Y", "title":MARION_FLAT_TITLE, "track":MARION_TITLE,
            "album":"Celebrating John Williams", "duration":251.0,
            "artists":["Los Angeles Philharmonic","Gustavo Dudamel"],
            "channel":"LA Phil", "uploader":"LA Phil",
            "channel_id":channel_id, "channel_is_verified":true,
            "description":"Provided to YouTube by Universal Music Group\n\nMarion's Theme (From \"Raiders of the Lost Ark\" / Live at Walt Disney Concert Hall, Los Angeles / 2019) · Los Angeles Philharmonic · Gustavo Dudamel\n\nCelebrating John Williams\n\nAuto-generated by YouTube.",
            "url":"https://media.googlevideo.com/audio", "acodec":"mp4a.40.2",
            "vcodec":"none", "ext":"m4a", "protocol":"https", "format_id":"140",
        });
        // The distributor's own dated performance title equals the request's
        // and the runtime is within 2 s: metadata alone proves the recording.
        // A lead that is only close in runtime (below) stays a
        // fingerprint-eligible Resolved rejection (title, artists and runtime
        // agree, nothing conflicts); the existing AcoustID step then decides.
        let metadata_proof = |info: &Value| {
            let mut candidate = flat.clone();
            let audio = acquisition::preview_audio_from_metadata(&candidate, info).unwrap();
            verify_with_discogs_credit_variant_and_options_traced(
                &request,
                &[],
                &[],
                None,
                &mut candidate,
                &audio,
                true,
                MatchLevel::Balanced,
                &store,
                None,
                options.clone(),
                None,
            )
            .is_some()
        };
        assert!(metadata_proof(&info), "exact dated distributor title");
        let mut other_date = info.clone();
        other_date["track"] = json!(MARION_TITLE.replace("2019", "2018"));
        assert!(!metadata_proof(&other_date), "another performance date");
        let mut info = info;
        info["duration"] = json!(254.0);
        assert!(!metadata_proof(&info), "runtime 3 s off");
        let eligible = |info: &Value| {
            let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
            let sink_events = events.clone();
            let trace = super::super::SourceTrace::new(None, None, None).with_test_sink(
                std::sync::Arc::new(move |event: Value| sink_events.lock().unwrap().push(event)),
            );
            let mut candidate = flat.clone();
            let audio = acquisition::preview_audio_from_metadata(&candidate, info).unwrap();
            let proof = verify_with_discogs_credit_variant_and_options_traced(
                &request,
                &[],
                &[],
                None,
                &mut candidate,
                &audio,
                true,
                MatchLevel::Balanced,
                &store,
                None,
                options.clone(),
                Some(&trace),
            );
            assert!(proof.is_none(), "{:?}", events.lock().unwrap());
            let rejection = trace.resolved_rejection(&flat.id)?;
            let captured = events.lock().unwrap().clone();
            crate::acoustid_verification::metadata_only_blockers(&rejection.assessment)
                .then_some((rejection, captured))
        };
        let (rejection, events) = eligible(&info).expect("fingerprint-eligible lead");
        assert!(
            events.iter().any(|event| event
                .to_string()
                .contains("truncated_title_resolved_from_track")),
            "{events:?}"
        );
        assert_eq!(rejection.resolved.title, MARION_TITLE, "{events:?}");
        let mut accepted = flat.clone();
        assert!(
            accept_with_audio_fingerprint(
                &request,
                &mut accepted,
                rejection,
                MatchLevel::Balanced,
                None,
                "00000000-0000-4000-8000-000000000001",
                0.97,
            )
            .is_some(),
            "{events:?}"
        );

        let mut no_track = info.clone();
        no_track.as_object_mut().unwrap().remove("track");
        assert!(eligible(&no_track).is_none());
        let mut truncated_track = info.clone();
        truncated_track["track"] = json!(MARION_FLAT_TITLE);
        assert!(eligible(&truncated_track).is_none());
        let mut unverified = info.clone();
        unverified["channel_is_verified"] = json!(false);
        assert!(eligible(&unverified).is_none());
        let mut other_artists = info.clone();
        other_artists["artists"] = json!(["Berliner Philharmoniker"]);
        other_artists["channel"] = json!("Berliner Philharmoniker");
        other_artists["uploader"] = json!("Berliner Philharmoniker");
        other_artists["description"] = json!(format!(
            "Provided to YouTube by Universal Music Group\n\n{MARION_TITLE} · Berliner Philharmoniker\n\nCelebrating John Williams\n\nAuto-generated by YouTube."
        ));
        assert!(eligible(&other_artists).is_none());
        let mut lacking_request_artist = other_artists.clone();
        lacking_request_artist["artists"] = json!(["Berliner Philharmoniker", "Gustavo Dudamel"]);
        lacking_request_artist["description"] = json!(format!(
            "Provided to YouTube by Universal Music Group\n\n{MARION_TITLE} · Berliner Philharmoniker · Gustavo Dudamel\n\nCelebrating John Williams\n\nAuto-generated by YouTube."
        ));
        assert!(eligible(&lacking_request_artist).is_none());
    }

    fn official_release_fixture() -> (Track, crate::playback_sources::ResolvedRejection) {
        use crate::recording_match::MatchDimensions;
        let mut request = marion_request();
        request.album = Some("Celebrating John Williams".into());
        request.track_number = Some(4);
        let mut resolved = marion_flat(MARION_TITLE, 250.0);
        resolved.source_metadata = Some(json!({
            "provider":"youtube", "sourceMetadataOrigin":"ytDlpFullInfo",
            "resolvedProviderId":"Q71-WZ5IG7Y",
            "youtubeGeneratedDistributor":"Universal Music Group",
            "youtubeGeneratedAlbum":"Celebrating John Williams",
            "youtubeMusicAlbumPosition":{"album":"Celebrating John Williams","position":4},
        }));
        let assessment = MatchAssessment {
            relationship: MatchRelationship::Unresolved,
            action: MatchAction::Inspect,
            alternative_kind: None,
            reasons: vec![],
            dimensions: MatchDimensions {
                title: Comparison::Agree,
                artists: Comparison::Agree,
                guests: Comparison::Unknown,
                version: Comparison::Unknown,
                runtime: Comparison::Agree,
                isrc: Comparison::Unknown,
                work: Comparison::Unknown,
            },
            proof_strength: ProofStrength::MetadataOnly,
            evidence: None,
            playback_only: false,
        };
        (
            request,
            crate::playback_sources::ResolvedRejection {
                resolved,
                assessment,
            },
        )
    }

    #[test]
    fn official_release_slot_and_runtime_accept_without_a_fingerprint() {
        let (request, rejection) = official_release_fixture();
        assert!(official_release_proof(&request, &rejection));
        let mut lead = request.clone();
        lead.provenance = json!({"playbackRadioLead":{"provider":"deezer","id":"1"}});
        assert!(!official_release_proof(&lead, &rejection));
        let mut candidate = rejection.resolved.clone();
        let proof = accept_with_official_release(
            &request,
            &mut candidate,
            rejection,
            MatchLevel::Balanced,
            None,
        )
        .expect("official release accepted");
        assert_eq!(proof.diagnostic_label(), "verified_extractor");
        let assessment = &candidate.source_metadata.as_ref().unwrap()["matching"]["assessment"];
        assert_eq!(assessment["action"], "accept");
        assert_eq!(assessment["relationship"], "exact");
        assert_eq!(assessment["proofStrength"], "recordingIdentifier");
        assert_eq!(
            candidate.source_metadata.as_ref().unwrap()["officialReleaseProof"]["position"],
            4
        );
    }

    #[test]
    fn official_release_proof_needs_every_one_of_album_slot_runtime_and_distributor() {
        let (request, rejection) = official_release_fixture();
        let variants: Vec<(
            &str,
            Box<dyn Fn(&mut Track, &mut crate::playback_sources::ResolvedRejection)>,
        )> = vec![
            ("other slot", Box::new(|t, _| t.track_number = Some(5))),
            (
                "other album",
                Box::new(|t, _| t.album = Some("Another Album".into())),
            ),
            ("no album", Box::new(|t, _| t.album = None)),
            (
                "runtime 3 s off",
                Box::new(|_, r| r.resolved.duration_seconds = Some(254.0)),
            ),
            (
                "not distributor generated",
                Box::new(|_, r| {
                    r.resolved.source_metadata.as_mut().unwrap()["youtubeGeneratedDistributor"] =
                        json!("")
                }),
            ),
            (
                "generated album differs",
                Box::new(|_, r| {
                    r.resolved.source_metadata.as_mut().unwrap()["youtubeGeneratedAlbum"] =
                        json!("Another Album")
                }),
            ),
            (
                "slot unverified",
                Box::new(|_, r| {
                    r.resolved.source_metadata.as_mut().unwrap()["youtubeMusicAlbumPosition"] =
                        json!(null)
                }),
            ),
            (
                "different video resolved",
                Box::new(|_, r| {
                    r.resolved.source_metadata.as_mut().unwrap()["resolvedProviderId"] =
                        json!("AAAAAAAAAAA")
                }),
            ),
            (
                "title conflict",
                Box::new(|_, r| r.assessment.dimensions.title = Comparison::Conflict),
            ),
        ];
        for (name, change) in variants {
            let (mut request, mut rejection) = (request.clone(), rejection.clone());
            change(&mut request, &mut rejection);
            assert!(!official_release_proof(&request, &rejection), "{name}");
        }
    }
}
