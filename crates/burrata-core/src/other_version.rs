//! When the requested recording is not found: which other upload is the same
//! song by the same artist in another performance (live, another year or take,
//! a re-recording), good enough to play with a note.
//!
//! It is never the requested recording. Covers, karaoke, tributes, remixes,
//! edits, excerpts, medleys and other movements are not performances of this
//! kind.

use crate::models::{Candidate, Track};
use crate::recording_identity::version_categories;
use crate::recording_match::{Comparison, MatchAction, MatchAssessment, MatchReason};

/// Words an upload may not add to the requested song.
const OTHER_CONTENT: &[&str] = &[
    "cover",
    "karaoke",
    "tribute",
    "instrumental",
    "backing",
    "remix",
    "remixed",
    "mix",
    "edit",
    "dub",
    "acapella",
    "acappella",
    "cappella",
    "medley",
    "megamix",
    "mashup",
    "excerpt",
    "excerpts",
    "snippet",
    "teaser",
    "trailer",
    "preview",
    "reaction",
    "tutorial",
    "lesson",
    "sped",
    "slowed",
    "reverb",
    "nightcore",
    "loop",
    "hour",
    "hours",
    "album",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OtherVersion {
    /// The upload says it is a live performance.
    pub live: bool,
}

/// What an assessment alone must prove before an upload can be another version.
pub fn may_be_other_version(assessment: &MatchAssessment) -> bool {
    let dimensions = &assessment.dimensions;
    assessment.action != MatchAction::Accept
        && dimensions.title == Comparison::Agree
        && dimensions.artists == Comparison::Agree
        && dimensions.guests != Comparison::Conflict
        && dimensions.work != Comparison::Conflict
        && !assessment.reasons.iter().any(|reason| {
            matches!(
                reason,
                MatchReason::SourceIdentityConflict
                    | MatchReason::PermissionRestricted
                    | MatchReason::PreviewTooShort
                    | MatchReason::FullAlbumContent
                    | MatchReason::UnresolvedAnnotation
                    | MatchReason::ParsingIncomplete
                    | MatchReason::EmptyIdentityKey
                    | MatchReason::ConflictingRequestIdentifiers
                    | MatchReason::ConflictingRequestVersions
                    | MatchReason::ConflictingCandidateVersions
            )
        })
}

fn words(text: &str) -> Vec<String> {
    crate::matching::normalize(text)
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

pub fn other_version(
    track: &Track,
    candidate: &Candidate,
    assessment: &MatchAssessment,
) -> Option<OtherVersion> {
    if !may_be_other_version(assessment) {
        return None;
    }
    // Someone who asked for a remix or a cover wants that one.
    let asked = format!(
        "{} {}",
        track.title,
        track.version.as_deref().unwrap_or_default()
    );
    let wanted = version_categories(&asked);
    if wanted.mix || wanted.cover {
        return None;
    }
    let meta = candidate.source_metadata.as_ref();
    let stated = format!(
        "{} {} {}",
        candidate.title,
        meta.and_then(|meta| meta["version"].as_str())
            .unwrap_or_default(),
        meta.and_then(|meta| meta["track"].as_str())
            .unwrap_or_default(),
    );
    let asked_words = words(&asked);
    let added: Vec<_> = words(&stated)
        .into_iter()
        .filter(|word| !asked_words.contains(word))
        .collect();
    if added
        .iter()
        .any(|word| OTHER_CONTENT.contains(&word.as_str()))
    {
        return None;
    }
    let live = added
        .iter()
        .any(|word| matches!(word.as_str(), "live" | "concert" | "unplugged"));
    // A version conflict has to be one of performance, which the upload states.
    if assessment.dimensions.version == Comparison::Conflict
        && !live
        && !version_categories(&added.join(" ")).performance
        && !added.iter().any(|word| {
            matches!(
                word.as_str(),
                "version" | "recording" | "rerecorded" | "take"
            )
        })
    {
        return None;
    }
    // An excerpt is much shorter, a medley or a set much longer. A live
    // performance may run longer; a classical work keeps to its length.
    let (wanted_seconds, found) = track.duration_seconds.zip(candidate.duration_seconds)?;
    // Without a stated difference this is only an unverified copy, which
    // stays a "Play anyway" offer.
    if !live
        && assessment.dimensions.version != Comparison::Conflict
        && assessment.dimensions.runtime == Comparison::Agree
        && assessment.dimensions.isrc != Comparison::Conflict
        && !assessment
            .reasons
            .contains(&MatchReason::ReleaseUnconfirmed)
    {
        return None;
    }
    let (shortest, longest) = if crate::recording_match::classical_release_decides(track) {
        (0.85, 1.15)
    } else if live {
        (0.8, 1.5)
    } else {
        (0.85, 1.2)
    };
    (wanted_seconds > 0. && (shortest..=longest).contains(&(found / wanted_seconds)))
        .then_some(OtherVersion { live })
}

/// What a guest's page needs to say that another version is playing: the
/// public upload's title and what differs, nothing else about the matching.
pub fn guest_notice(matching: &serde_json::Value) -> Option<serde_json::Value> {
    let other = matching.get("otherVersion")?.as_object()?;
    let title: String = matching["resolvedRecording"]["title"]
        .as_str()
        .unwrap_or_default()
        .chars()
        .take(300)
        .collect();
    Some(serde_json::json!({
        "assessment": {"relationship": "alternative", "action": "accept", "alternativeKind": "performance"},
        "resolvedRecording": {"title": title},
        "otherVersion": {
            "live": other.get("live").and_then(serde_json::Value::as_bool),
            "releasedYear": other.get("releasedYear").and_then(serde_json::Value::as_str),
        },
    }))
}

#[cfg(test)]
#[path = "other_version_tests.rs"]
mod tests;
