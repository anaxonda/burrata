//! Typed, conservative comparison of a requested recording with provider evidence.
//! Legacy confidence and reason strings are intentionally not consulted here.
use crate::{
    models::{Candidate, CandidateSource, Track},
    recording_identity::{
        normalize_isrc, parse_recording_text, parse_title, AnnotationKind, AnnotationObservation,
        DurationObservation, EvidenceAuthority, EvidenceOrigin, IdentifierObservation,
        PerformerObservation, PreparedRecordingEvidence, RecordingIdentity, TextObservation,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[path = "recording_match_beatport_release.rs"]
mod beatport_release;
pub use beatport_release::soundcloud_purchase_release_id;

pub const EVALUATOR_VERSION: &str = "65";
// Repeated whitespace is also a common uploader artist/title separator.
const CAPTION_SEPARATORS: [&str; 8] = [" - ", " – ", " — ", " | ", "  ", "－", "｜", "："];

/// Caption boundaries are presentation evidence, never a recording identifier.
/// Quoted titles must be complete and balanced; dangling or nested quotes stay
/// literal. Keep legacy separator order and first/all-occurrence behavior.
fn caption_splits(raw: &str, all_occurrences: bool) -> impl Iterator<Item = (&str, &str)> {
    let legacy = CAPTION_SEPARATORS.into_iter().flat_map(move |separator| {
        raw.match_indices(separator)
            .take(if all_occurrences { usize::MAX } else { 1 })
            .map(move |(index, _)| (&raw[..index], &raw[index + separator.len()..]))
    });
    let trimmed = raw.trim_end();
    let quoted = [
        (" \"", '"'),
        (" “", '”'),
        (" ‘", '’'),
        (" '", '\''),
        ("「", '」'),
        ("『", '』'),
    ]
    .into_iter()
    .filter_map(move |(marker, close)| {
        let (artist, suffix) = trimmed.split_once(marker)?;
        let title = suffix.strip_suffix(close)?;
        let open = marker.chars().last()?;
        (!artist.trim().is_empty()
            && !title.trim().is_empty()
            && !title.contains(open)
            && !title.contains(close))
        .then_some((artist, title))
    });
    legacy
        .chain(quoted)
        .take(if raw.len() > 2048 { 0 } else { usize::MAX })
}

pub use crate::match_policy::{FlexibleMatchingOptions, MatchLevel, MatchPolicy};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum MatchStage {
    Search,
    Resolved,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Comparison {
    Agree,
    Unknown,
    Conflict,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum MatchRelationship {
    Exact,
    Probable,
    Alternative,
    Unresolved,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum AlternativeKind {
    Release,
    Performance,
    Remix,
    OtherArtist,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum MatchAction {
    Inspect,
    Accept,
    Enrich,
    Reject,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum MatchReason {
    TitleAgrees,
    TitleConflict,
    ArtistAgrees,
    ArtistConflict,
    SourceIdentityConflict,
    GuestAgrees,
    GuestMissing,
    GuestConflict,
    VersionAgrees,
    VersionConflict,
    UnspecifiedVersionAllowed,
    RuntimeAgrees,
    RuntimeConflict,
    DurationLimitExceeded,
    DurationLimitUnavailable,
    RuntimeVarianceAccepted,
    RecordingScopedRuntimeVariant,
    RecordingScopedTitleAlias,
    FilenameCaptionOnly,
    IsrcAgrees,
    IsrcConflict,
    WorkLinked,
    SoundtrackWorkConflict,
    InsufficientEvidence,
    ExtractorNeedsInspection,
    PermissionRestricted,
    PreviewTooShort,
    FullAlbumContent,
    ConflictingRequestIdentifiers,
    TitleCreditHintUnverified,
    UnresolvedAnnotation,
    EmptyIdentityKey,
    ConflictingRequestVersions,
    ConflictingCandidateVersions,
    ParsingIncomplete,
    /// A classical work the performer may have recorded more than once, and
    /// nothing says this upload comes from the requested release.
    ReleaseUnconfirmed,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MatchDimensions {
    pub title: Comparison,
    pub artists: Comparison,
    pub guests: Comparison,
    pub version: Comparison,
    pub runtime: Comparison,
    pub isrc: Comparison,
    pub work: Comparison,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default, Copy)]
#[serde(rename_all = "camelCase")]
pub enum ProofStrength {
    #[default]
    MetadataOnly,
    RecordingIdentifier,
    AudioFingerprint,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MatchAssessment {
    pub relationship: MatchRelationship,
    pub action: MatchAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alternative_kind: Option<AlternativeKind>,
    pub reasons: Vec<MatchReason>,
    pub dimensions: MatchDimensions,
    #[serde(default)]
    pub proof_strength: ProofStrength,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<ComparedEvidence>,
    /// Good enough to play now, but no evidence of the recording: never stored, and never used to
    /// accept a download or to fill in metadata.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub playback_only: bool,
}

fn norm(s: &str) -> String {
    crate::matching::normalize(s)
}
fn norm_artist(s: &str) -> String {
    crate::matching::normalize_single_artist_name(s)
}
fn label_key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}
fn valid_duration(d: Option<f64>) -> Option<f64> {
    d.filter(|x| x.is_finite() && (1.0..=86400.0).contains(x))
}
fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 2.0_f64.max(a.min(b) * 0.02)
}

/// How much longer a fully credited "Title Performer" upload may run.
const LONGER_ROSTER_UPLOAD_SECONDS: f64 = 8.0;

pub fn runtime_close(a: f64, b: f64) -> bool {
    a.is_finite() && b.is_finite() && a > 0.0 && b > 0.0 && close(a, b)
}
#[derive(Default)]
struct ArtistArrayObservation {
    names: Vec<String>,
    declared: bool,
    uncertain: bool,
}

fn artist_array_observation(meta: &Value) -> ArtistArrayObservation {
    let mut observation = ArtistArrayObservation::default();
    let mut selected_performers: Option<Vec<String>> = None;
    for key in ["artists", "artistNames"] {
        if let Some(value) = meta.get(key) {
            if value.is_null() {
                continue;
            }
            let Some(values) = value.as_array() else {
                // A malformed non-null credit field is uncertainty, not
                // permission to fall through to a different field.
                observation.declared = true;
                observation.uncertain = true;
                continue;
            };
            // A malformed/oversized list is not partial credit evidence.
            if values.is_empty() {
                continue;
            }
            observation.declared = true;
            if values.len() > 32 {
                observation.uncertain = true;
                continue;
            }
            let mut names = Vec::new();
            let mut malformed = false;
            for value in values {
                if let Some(name) = value.as_str() {
                    if name.trim().is_empty() || name.len() > 512 {
                        malformed = true;
                        break;
                    }
                    names.push(name.to_owned());
                } else if let Some(name) = value["name"].as_str() {
                    if name.trim().is_empty() || name.len() > 512 {
                        malformed = true;
                        break;
                    }
                    let role = match value.get("role") {
                        None | Some(Value::Null) => "artist",
                        Some(Value::String(role)) => role.as_str(),
                        Some(_) => {
                            malformed = true;
                            break;
                        }
                    };
                    if crate::recording_identity::is_performer_credit_role(role) {
                        names.push(name.to_owned());
                    } else if !crate::recording_identity::is_non_performer_credit_role(role) {
                        // Preserve an unfamiliar role as uncertainty rather
                        // than silently treating its artist as a nonperformer.
                        malformed = true;
                        break;
                    }
                } else {
                    malformed = true;
                    break;
                }
            }
            if malformed {
                observation.uncertain = true;
                continue;
            }
            // Separate composer or other non-performer rows do not contradict
            // a performer row for the same person. Compare only performer sets.
            if names.is_empty() {
                continue;
            }
            if let Some(existing) = &selected_performers {
                let mut existing_keys = existing
                    .iter()
                    .map(|name| norm_artist(name))
                    .collect::<Vec<_>>();
                let mut current_keys = names
                    .iter()
                    .map(|name| norm_artist(name))
                    .collect::<Vec<_>>();
                existing_keys.sort();
                current_keys.sort();
                if existing_keys != current_keys {
                    observation.uncertain = true;
                }
            } else {
                selected_performers = Some(names);
            }
        }
    }
    if observation.uncertain {
        observation.names.clear();
    } else if let Some(names) = selected_performers {
        observation.names = names;
    }
    observation
}

fn field_artist_names(meta: &Value) -> Vec<String> {
    let observation = artist_array_observation(meta);
    if observation.declared {
        return observation.names;
    }
    // A singular catalog artist is structured evidence; uploader/channel is not.
    ["artist", "catalogArtist"]
        .iter()
        .filter_map(|k| meta[*k].as_str())
        .map(str::to_owned)
        .collect()
}

fn explicit_performer_credit_completeness(candidate: &Candidate, meta: &Value) -> bool {
    if meta["provider"].as_str() != Some(candidate.provider.as_str())
        || meta["performerCreditsComplete"] != true
        || field_artist_names(meta).is_empty()
    {
        return false;
    }
    match candidate.provider.as_str() {
        "monochrome" => meta["trackId"].as_str().is_some_and(|id| {
            candidate.id == format!("monochrome:{id}")
                && meta["catalogTitle"]
                    .as_str()
                    .is_some_and(|title| !title.trim().is_empty())
        }),
        "youtube" => {
            let id = candidate.id.strip_prefix("youtube:").unwrap_or_default();
            !id.is_empty()
                && meta["resolvedProviderId"].as_str() == Some(id)
                && matches!(
                    meta["sourceMetadataOrigin"].as_str(),
                    Some("ytDlpCandidateMetadata" | "ytDlpFullInfo")
                )
        }
        _ => false,
    }
}

fn verified_musicbrainz_performer_credits_complete(
    track: &Track,
    candidate: &Candidate,
    meta: &Value,
) -> bool {
    if !matches!(candidate.provider.as_str(), "catalog" | "musicbrainz")
        || meta["provider"].as_str() != Some("musicbrainz")
        || meta["verified"] != true
        || meta["performerCreditsComplete"] != true
        || field_artist_names(meta).is_empty()
    {
        return false;
    }
    let Some(recording_id) = meta["recordingId"].as_str() else {
        return false;
    };
    uuid::Uuid::parse_str(recording_id).is_ok()
        && track.provenance["recordingId"].as_str() == Some(recording_id)
}

fn verified_recording_binding(track: &Track, candidate: &Candidate, meta: &Value) -> bool {
    let Some(recording_id) = meta["recordingId"].as_str() else {
        return false;
    };
    if recording_id.is_empty() || track.provenance["recordingId"].as_str() != Some(recording_id) {
        return false;
    }
    match candidate.provider.as_str() {
        "catalog" | "musicbrainz" => {
            meta["provider"].as_str() == Some("musicbrainz")
                && meta["verified"] == true
                && valid_musicbrainz_id(recording_id)
                && candidate.id.split(':').next_back() == Some(recording_id)
        }
        "bandcamp" => {
            meta["provider"].as_str() == Some("bandcamp")
                && meta["recordingProof"].as_str() == Some("strongBound")
        }
        _ => false,
    }
}

#[derive(Debug, Clone)]
struct VerifiedSoulseekFilenameObservations {
    normalized_title: String,
    folder_artist: Option<String>,
}

/// Peer filename observations are accepted only on a typed Soulseek candidate
/// when the complete observation object exactly matches a fresh derivation from
/// that candidate's typed filename. They remain uploader-caption evidence.
fn verified_soulseek_filename_observations(
    candidate: &Candidate,
    metadata: &Value,
) -> Option<VerifiedSoulseekFilenameObservations> {
    if candidate.provider != "slskd"
        || metadata["sourceMetadataOrigin"].as_str() != Some("slskdFilename")
    {
        return None;
    }
    let CandidateSource::Soulseek { filename, .. } = candidate.source.as_ref()? else {
        return None;
    };
    let supplied = metadata.get("filenameObservations")?;
    let raw_basename = supplied["rawBasename"].as_str()?;
    if raw_basename != candidate.title
        || supplied["authority"].as_str() != Some("uploaderCaption")
        || supplied["creditsComplete"] != false
    {
        return None;
    }
    let expected =
        crate::recording_filename::verified_filename_observations(filename, raw_basename)?;
    if supplied != &expected {
        return None;
    }
    let normalized_title = expected["normalizedTitle"].as_str()?;
    if normalized_title.trim().is_empty() || normalized_title.len() > 512 {
        return None;
    }
    let folder_artist = expected["folderArtist"]
        .as_str()
        .filter(|artist| !artist.trim().is_empty() && artist.len() <= 256)
        .map(str::to_owned);
    Some(VerifiedSoulseekFilenameObservations {
        normalized_title: normalized_title.to_owned(),
        folder_artist,
    })
}

pub fn verified_soulseek_folder_artist(candidate: &Candidate) -> Option<String> {
    let metadata = candidate.source_metadata.as_ref()?;
    verified_soulseek_filename_observations(candidate, metadata)?.folder_artist
}
/// Remove only balanced, known presentation labels. Semantic labels such as
/// Live, Instrumental, remixes or tuning annotations remain recording evidence.
fn strip_caption_presentation(mut raw: &str) -> &str {
    for _ in 0..4 {
        let bracketed = crate::matching::split_balanced_trailing_parenthetical(raw)
            .or_else(|| crate::matching::split_balanced_trailing_square_group(raw));
        let Some((base, label)) = bracketed else {
            break;
        };
        if !crate::recording_identity::is_presentation_label(label) {
            break;
        }
        raw = base.trim_end();
    }
    raw
}

fn explicit_policy_version_annotation_key(label: &str) -> Option<String> {
    let normalized = norm(label);
    let words = normalized.split_whitespace().collect::<Vec<_>>();
    if words.is_empty() || words.len() > 6 {
        return None;
    }
    let is_year = |word: &str| {
        word.len() == 4
            && word.bytes().all(|byte| byte.is_ascii_digit())
            && (word.starts_with("19") || word.starts_with("20"))
    };
    let is_version_word = |word: &str| {
        matches!(
            word,
            "live"
                | "acoustic"
                | "demo"
                | "remix"
                | "edit"
                | "mix"
                | "dub"
                | "cover"
                | "karaoke"
                | "instrumental"
                | "unplugged"
        )
    };
    if words.len() == 2
        && ((is_version_word(words[0]) && is_year(words[1]))
            || (is_year(words[0]) && is_version_word(words[1])))
    {
        return Some(normalized);
    }
    if words.len() >= 2 && words[0] == "live" && is_year(words[1]) {
        return Some(normalized);
    }
    matches!(
        normalized.as_str(),
        "live version"
            | "live recording"
            | "live session"
            | "live performance"
            | "acoustic live"
            | "live acoustic"
            | "acoustic session"
            | "unplugged"
            | "karaoke"
            | "karaoke version"
            | "karaoke mix"
            | "cover version"
            | "demo recording"
    )
    .then_some(normalized)
}

fn parse_recording_text_for_match(raw: &str) -> crate::recording_identity::ParsedRecordingText {
    let mut parsed = parse_recording_text(raw);
    for annotation in &mut parsed.annotations {
        if annotation.kind == AnnotationKind::Unresolved
            && explicit_policy_version_annotation_key(&annotation.value).is_some()
        {
            annotation.kind = AnnotationKind::SemanticVersion;
        }
    }
    parsed
}

fn caption_semantic_version(raw: &str) -> Option<String> {
    let mut remaining = strip_caption_presentation(raw).to_owned();
    for _ in 0..4 {
        let parsed = parse_title(&remaining);
        if parsed.version.is_some() {
            return parsed.version;
        }
        let policy_parsed = parse_recording_text_for_match(&remaining);
        if let Some(version) = policy_parsed.semantic_versions().next() {
            return Some(version.to_owned());
        }
        if parsed.featured_credit.is_none() || parsed.title == remaining {
            break;
        }
        remaining = parsed.title;
    }
    None
}

fn caption_feature_credits(raw: &str) -> Vec<String> {
    let mut remaining = strip_caption_presentation(raw).to_owned();
    let mut credits = Vec::new();
    for _ in 0..4 {
        let parsed = parse_title(&remaining);
        let recognized = parsed.featured_credit.is_some() || parsed.version.is_some();
        if let Some(credit) = parsed.featured_credit {
            credits.push(credit);
        }
        if !recognized || parsed.title == remaining {
            break;
        }
        remaining = parsed.title;
    }
    credits
}

fn caption_base_without_features(raw: &str) -> String {
    let mut remaining = strip_caption_presentation(raw).to_owned();
    for _ in 0..4 {
        let parsed = parse_title(&remaining);
        if parsed.featured_credit.is_none() || parsed.title == remaining {
            break;
        }
        remaining = parsed.title;
    }
    remaining.trim().to_owned()
}

/// Read feature names from the side of a caption separator whose base matches
/// the requested recording title. This avoids treating an artist name such as
/// "Band Featuring Friends" as a guest annotation in artist-first captions.
fn caption_features_for_requested_title(
    raw: &str,
    requested_title: &str,
    expected_credits: &[String],
) -> Vec<String> {
    let wanted = title_key(requested_title);
    if wanted.is_empty() || raw.len() > 2048 {
        return Vec::new();
    }
    for (prefix, suffix) in caption_splits(raw, true) {
        let prefix = prefix.trim();
        let suffix = suffix.trim();
        if title_key(&caption_base_without_features(suffix)) == wanted {
            let prefix_is_expected_whole_credit = expected_credits
                .iter()
                .any(|credit| norm_artist(credit) == norm_artist(prefix));
            let mut features = if prefix_is_expected_whole_credit {
                Vec::new()
            } else {
                caption_feature_credits(prefix)
            };
            features.extend(caption_feature_credits(suffix));
            return features;
        }
    }
    guest_from_title(raw)
}

/// Interpret the less common `Title - Artist, Guest` filename ordering only
/// for a Soulseek filename caption whose left side is the exact requested
/// base title and whose right side names every requested performer. This is
/// request-scoped uploader-caption evidence; extra names remain open-world and
/// never establish complete credits.
fn title_first_filename_caption(track: &Track, raw: &str) -> Option<(String, Vec<String>)> {
    let (raw_title, raw_credits) = raw.split_once(" - ")?;
    if raw_title.trim().is_empty()
        || raw_credits.trim().is_empty()
        || raw.len() > 2048
        || raw_credits.len() > 1536
    {
        return None;
    }

    let requested = parse_title(&track.title);
    // A filename cannot establish a requested or candidate edition. Leave any
    // semantic annotation for the ordinary evaluator to inspect or reject.
    if requested.version.is_some()
        || track
            .version
            .as_deref()
            .is_some_and(|version| !version.trim().is_empty())
    {
        return None;
    }
    let title = parse_recording_text(raw_title.trim());
    let parsed_credits = parse_recording_text(raw_credits.trim());
    if title.parsing_incomplete
        || !title.annotations.is_empty()
        || parsed_credits.parsing_incomplete
        || !parsed_credits.annotations.is_empty()
        || title_key(&title.base_title) != title_key(&requested.title)
    {
        return None;
    }

    let requested_guests = requested
        .featured_credit
        .into_iter()
        .chain(guest_from_title(&track.title))
        .collect::<Vec<_>>();
    let required = requested_credit_parts_for_track(track, &track.artist, &requested_guests);
    if required.is_empty() || required.len() > 16 {
        return None;
    }

    let raw_parts = split_credits(raw_credits.trim());
    if raw_parts.is_empty() || raw_parts.len() > 32 || raw_parts.iter().any(|part| part.len() > 256)
    {
        return None;
    }
    // Expand a compound caption credit only when its components independently
    // cover requested credits; otherwise preserve it as one open-world credit.
    let mut credits = expanded_credits(&raw_parts, &required);
    let mut seen = std::collections::HashSet::new();
    credits.retain(|credit| seen.insert(norm_artist(credit)));
    let actual = credits
        .iter()
        .map(|credit| norm_artist(credit))
        .collect::<Vec<_>>();
    if required
        .iter()
        .map(|credit| norm_artist(credit))
        .any(|credit| credit.is_empty() || !actual.contains(&credit))
    {
        return None;
    }
    Some((title.base_title, credits))
}

fn guest_from_title(raw: &str) -> Vec<String> {
    let raw = strip_caption_presentation(raw);
    let parsed = parse_recording_text(raw);
    let mut found = parsed
        .annotations
        .iter()
        .filter(|annotation| annotation.kind == AnnotationKind::FeaturedCredit)
        .map(|annotation| annotation.value.clone())
        .collect::<Vec<_>>();
    let lower = raw.to_ascii_lowercase();
    for marker in [
        // Bare "with" is ordinary title text (e.g. "Vibe With Me").
        // A credit needs an explicit annotation such as " - with Guest".
        " - with ",
        " feat. ",
        " feat ",
        " featuring ",
        " ft. ",
        " ft ",
        " w/ ",
        " w/",
        "(w/ ",
        " (cover by ",
    ] {
        if let Some(i) = lower.rfind(marker) {
            let suffix = raw[i + marker.len()..].trim();
            let suffix = suffix.trim_end_matches([')', ']']).trim();
            if !suffix.is_empty() && !suffix.starts_with('(') && !suffix.starts_with('[') {
                found.push(suffix.to_owned());
                break;
            }
        }
    }
    found
}
fn base_title(raw: &str) -> String {
    let mut t = parse_recording_text_for_match(raw).title_without_recognized_annotations();
    // Providers commonly append “- with Guest” to a catalog track title.
    let low = t.to_ascii_lowercase();
    for marker in [" - with ", " feat. ", " featuring ", " ft. "] {
        if let Some(i) = low.rfind(marker) {
            t = t[..i].trim().into();
            break;
        }
    }
    let without_closing_delimiters = t.trim_end_matches([')', ']']).trim();
    let mut t = if without_closing_delimiters.is_empty() {
        t.as_str()
    } else {
        without_closing_delimiters
    };
    let low = t.to_ascii_lowercase();
    for marker in [
        " - with ",
        " feat. ",
        " featuring ",
        " ft. ",
        " w/ ",
        " w/",
        "(w/ ",
        " (cover by ",
    ] {
        if let Some(i) = low.rfind(marker) {
            t = t[..i].trim();
            break;
        }
    }
    // A spaced ampersand is the conjunction "and" in a title rendering
    // ("Diamonds & Rust" / "Diamonds and Rust"). Normalization would otherwise
    // drop the symbol and leave the two spellings with different keys.
    let conjunction = t.contains(" & ").then(|| t.replace(" & ", " and "));
    let t = conjunction.as_deref().unwrap_or(t);
    let mut normalized = crate::matching::normalize_title_ignoring_intraword_apostrophes(t);
    for suffix in [
        " (original vocal)",
        " original vocal",
        " official audio",
        " official video",
        " official music video",
        " official lyric video",
        " visualizer",
    ] {
        if let Some(prefix) = normalized.strip_suffix(suffix) {
            normalized = prefix.trim().to_owned();
        }
    }
    normalized
}
fn title_key(raw: &str) -> String {
    base_title(raw)
}

pub fn same_retrieval_title(requested: &str, observed: &str) -> bool {
    let requested = title_key(requested);
    !requested.is_empty() && requested == title_key(observed)
}
fn features_match(expected: &[String], actual: &[String]) -> Comparison {
    if expected.is_empty() {
        return Comparison::Unknown;
    }
    if actual.is_empty() {
        return Comparison::Unknown;
    }
    let a = actual.iter().map(|s| norm_artist(s)).collect::<Vec<_>>();
    if expected.iter().all(|x| {
        let x = norm_artist(x);
        !x.is_empty() && a.iter().any(|y| y == &x)
    }) {
        Comparison::Agree
    } else {
        Comparison::Conflict
    }
}

/// Detect one-to-one accent-folded performer coverage without changing the
/// canonical artist key used anywhere else in matching. Callers must apply
/// the strict recording/title/runtime guards before using this as evidence.
fn accent_folded_covers_requested_credits(expected: &[String], actual: &[String]) -> bool {
    spelling_variant_covers_requested_credits(expected, actual, false)
}

/// One edit (insertion, deletion or substitution) between two folded
/// credit keys of at least five characters ("NOTHANKYOUU"/"NOTHANKYOU").
fn one_edit_credit_variant(requested: &str, observed: &str) -> bool {
    let a = requested.chars().collect::<Vec<_>>();
    let b = observed.chars().collect::<Vec<_>>();
    if a.len().min(b.len()) < 5 || a.len().abs_diff(b.len()) > 1 || a == b {
        return false;
    }
    let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let suffix = a[prefix..]
        .iter()
        .rev()
        .zip(b[prefix..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    a.len() - prefix - suffix <= 1 && b.len() - prefix - suffix <= 1
}

/// One-to-one coverage of the requested credits by accent-folded spellings,
/// and with `one_edit` also by single-edit spelling variants. Callers supply
/// the corroboration (an agreeing ISRC for `one_edit`).
fn spelling_variant_covers_requested_credits(
    expected: &[String],
    actual: &[String],
    one_edit: bool,
) -> bool {
    if expected.is_empty() || actual.is_empty() {
        return false;
    }
    let mut expected_seen = std::collections::HashSet::new();
    let mut matched_actual = std::collections::HashSet::new();
    let mut used_accent_variant = false;
    for requested in expected {
        let requested_key = norm_artist(requested);
        let folded_key = crate::recording_identity::artist_search_fold(requested);
        if requested_key.is_empty() || folded_key.is_empty() {
            return false;
        }
        if !expected_seen.insert(requested_key.clone()) {
            continue;
        }
        let mut matches = actual
            .iter()
            .enumerate()
            .filter(|(_, candidate)| {
                crate::recording_identity::artist_search_fold(candidate) == folded_key
            })
            .collect::<Vec<_>>();
        if matches.is_empty() && one_edit {
            matches = actual
                .iter()
                .enumerate()
                .filter(|(_, candidate)| {
                    one_edit_credit_variant(
                        &folded_key,
                        &crate::recording_identity::artist_search_fold(candidate),
                    )
                })
                .collect::<Vec<_>>();
        }
        if matches.len() != 1 || !matched_actual.insert(matches[0].0) {
            return false;
        }
        used_accent_variant |= norm_artist(matches[0].1) != requested_key;
    }
    used_accent_variant
}

/// One-to-one accent-insensitive coverage used only when a validated caption
/// and uploader independently corroborate the requested act. This does not
/// create a general artist alias: the caller also requires exact title,
/// matching runtime, nonconflicting edition, and a source-ID-bound caption.
fn search_folded_covers_requested_credits(expected: &[String], actual: &[String]) -> bool {
    if expected.is_empty() || actual.is_empty() {
        return false;
    }
    let mut expected_seen = std::collections::HashSet::new();
    let mut matched_actual = std::collections::HashSet::new();
    for requested in expected {
        let requested_key = norm_artist(requested);
        let folded_key = crate::recording_identity::artist_search_fold(requested);
        if requested_key.is_empty() || folded_key.is_empty() {
            return false;
        }
        if !expected_seen.insert(requested_key) {
            continue;
        }
        let matches = actual
            .iter()
            .enumerate()
            .filter(|(_, candidate)| {
                crate::recording_identity::artist_search_fold(candidate) == folded_key
            })
            .collect::<Vec<_>>();
        if matches.len() != 1 || !matched_actual.insert(matches[0].0) {
            return false;
        }
    }
    true
}

fn provider_version(meta: &Value) -> Option<String> {
    meta["version"]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
        .or_else(|| {
            meta["mix"]
                .as_str()
                .filter(|value| !value.trim().is_empty())
                .map(str::to_owned)
        })
        .or_else(|| {
            caption_semantic_version(
                meta["track"]
                    .as_str()
                    .or(meta["catalogTitle"].as_str())
                    .unwrap_or(meta["title"].as_str().unwrap_or_default()),
            )
        })
}
fn candidate_version(meta: &Value, caption: &str, label: Option<&str>) -> String {
    let from_meta = provider_version(meta);
    if let Some(v) = from_meta.filter(|v| !v.is_empty()) {
        return v;
    }
    let mut cleaned = caption.trim();
    if let Some(label) = label.filter(|s| !s.trim().is_empty()) {
        let norm_label = label_key(label);
        if let Some((before, tail)) = cleaned.rsplit_once(" [") {
            if tail.ends_with(']') && label_key(&tail[..tail.len() - 1]) == norm_label {
                cleaned = before;
            }
        }
    }
    if let Some(version) = caption_semantic_version(cleaned) {
        return version;
    }
    let presentation = norm(cleaned);
    if presentation.contains("cover by") {
        return "Cover".into();
    }
    if presentation.ends_with(" original vocal") || presentation.ends_with("(original vocal)") {
        return "Original Vocal".into();
    }
    if [
        "official music video",
        "official video",
        "official audio",
        "official lyric video",
        "preview",
        "visualizer",
    ]
    .iter()
    .any(|s| presentation.ends_with(s))
    {
        return "presentation video".into();
    }
    caption_semantic_version(cleaned).unwrap_or_default()
}
fn prepared_semantic_observations(
    evidence: &PreparedRecordingEvidence,
    requested: &str,
    context_title: &str,
    label: Option<&str>,
) -> Vec<String> {
    let mut values = Vec::new();
    for observation in &evidence.texts {
        let field = observation.origin.field.as_str();
        if matches!(
            field,
            "version"
                | "sourceMetadata.version"
                | "sourceMetadata.mix"
                | "sourceMetadata.performanceVersion"
        ) {
            if field == "version"
                && crate::matching::parse_runtime_only_version(&observation.parsed.original)
                    .is_some()
            {
                // A catalog clock supplies duration evidence. An empty version
                // key here would otherwise be treated as an explicit Original
                // alongside a named edition already present in the title.
                continue;
            }
            if !observation.parsed.original.trim().is_empty() {
                values.push(semantic_version(
                    context_title,
                    &observation.parsed.original,
                ));
            }
            continue;
        }
        let base = caption_track_title(
            &observation.parsed.base_title,
            requested,
            &observation.parsed.base_title,
            label,
        );
        if field != "title" && !field.starts_with("sourceMetadata.") {
            continue;
        }
        if !title_key(requested).is_empty() && title_key(&base) == title_key(requested) {
            values.extend(
                observation
                    .parsed
                    .semantic_versions()
                    .map(|version| semantic_version(context_title, version)),
            );
        }
    }
    // Original/album labels can accompany mastering labels, but an explicit
    // Original observation still contradicts Live or a named alternate mix.
    // Keep that empty semantic key as a conflict witness in the latter case.
    if !values
        .iter()
        .any(|value| !value.is_empty() && !crate::recording_identity::is_release_version(value))
    {
        values.retain(|value| !value.is_empty());
    }
    values.sort();
    values.dedup();
    // Generic "Remix" and a named remix are a compatible refinement; Original
    // versus Live is not. Preserve the specific observation for comparison.
    let generic = values
        .iter()
        .filter(|value| !version_kind(value).is_empty() && value.as_str() == version_kind(value))
        .filter(|value| {
            values
                .iter()
                .any(|other| other != *value && version_kinds(other).contains(value))
        })
        .cloned()
        .collect::<Vec<_>>();
    values.retain(|value| !generic.contains(value));
    values
}
/// A mastering/release label can describe the same live performance or mix.
/// Continue rejecting contradictory labels within either dimension. This
/// intentionally does not infer that two different performance/mix labels
/// identify one recording just because they occur together.
fn conflicting_semantic_observations(values: &[String]) -> bool {
    #[derive(PartialEq, Eq, PartialOrd, Ord, Clone, Copy, Debug)]
    enum EditionFacet {
        Mastering,
        Performance,
        Arrangement,
        Mix,
        Edit,
        Cover,
        /// A label naming no known facet ("Spanish Version", "Single
        /// Version"). Two different such labels contradict each other; one
        /// beside a known facet describes another dimension.
        Unknown,
    }
    let facets = |value: &str| {
        if crate::recording_identity::is_release_version(value) {
            return std::collections::BTreeSet::from([EditionFacet::Mastering]);
        }
        let facets = version_kinds(value)
            .iter()
            .map(|kind| match kind.as_str() {
                "cover" => EditionFacet::Cover,
                "live" | "demo" => EditionFacet::Performance,
                "acoustic" | "instrumental" | "karaoke" | "a cappella" | "acapella"
                | "acappella" | "a capella" => EditionFacet::Arrangement,
                "radio edit" | "extended mix" | "edit" | "extended version" => EditionFacet::Edit,
                // remix, dub, mono/stereo, sped up/slowed variants
                _ => EditionFacet::Mix,
            })
            .collect::<std::collections::BTreeSet<_>>();
        if facets.is_empty() {
            std::collections::BTreeSet::from([EditionFacet::Unknown])
        } else {
            facets
        }
    };
    let mastering = std::collections::BTreeSet::from([EditionFacet::Mastering]);
    values.iter().enumerate().any(|(index, left)| {
        values[index + 1..].iter().any(|right| {
            // The empty key is an explicit "original" witness: it contradicts
            // every label except a mastering/release one.
            if left.is_empty() || right.is_empty() {
                let other = if left.is_empty() { right } else { left };
                return facets(other) != mastering;
            }
            let (left, right) = (facets(left), facets(right));
            // Two different labels in the same dimension contradict; labels
            // in different dimensions (including mastering) do not.
            !left.is_disjoint(&right)
        })
    })
}

fn prepared_unknown_annotation(
    evidence: &PreparedRecordingEvidence,
    requested: &str,
    label: Option<&str>,
    canonical: Option<&str>,
) -> bool {
    evidence
        .texts
        .iter()
        .filter(|observation| {
            matches!(
                observation.origin.field.as_str(),
                "title" | "sourceMetadata.track" | "sourceMetadata.catalogTitle"
            ) && (canonical.is_none() || observation.origin.field != "sourceMetadata.track")
        })
        .any(|observation| {
            let parsed = &observation.parsed;
            let base =
                caption_track_title(&parsed.base_title, requested, &parsed.base_title, label);
            !title_key(requested).is_empty()
                && title_key(&base) == title_key(requested)
                && (parsed.parsing_incomplete
                    || parsed.annotations.iter().any(|annotation| {
                        annotation.kind == AnnotationKind::Unresolved
                            && !label.is_some_and(|known| {
                                !label_key(known).is_empty()
                                    && label_key(known) == label_key(&annotation.value)
                            })
                    }))
        })
}

fn captured_traxsource_collaboration_edition(track: &Track) -> Option<&str> {
    let manual = &track.provenance["manualFields"];
    if track.provider != "traxsource"
        || track.playback_range.is_some()
        || [
            "title",
            "version",
            "artist",
            "artistCredits",
            "durationSeconds",
        ]
        .iter()
        .any(|field| manual[*field] == true)
    {
        return None;
    }
    let version = track.version.as_deref()?;
    let (edition, clock) = crate::matching::split_balanced_trailing_parenthetical(version)?;
    let duration = crate::matching::parse_runtime_only_version(&format!("({clock})"))?;
    if (valid_duration(track.duration_seconds)? - duration).abs() > 1.0
        || !crate::matching::has_exact_chart_version_capture(track, version)
    {
        return None;
    }
    let (left, right) = edition
        .split_once(" x ")
        .or_else(|| edition.split_once(" X "))?;
    let (left, right) = (norm_artist(left), norm_artist(right));
    let credits = structured_primary_credits(track, &track.artist);
    let [first, second] = credits.as_slice() else {
        return None;
    };
    let (first, second) = (norm_artist(first), norm_artist(second));
    (!left.is_empty() && left != right && (left, right) == (first, second)).then_some(edition)
}

fn split_captured_chart_edition<'a>(
    raw: &'a str,
    requested_title: &str,
    edition: Option<&str>,
) -> Option<&'a str> {
    let edition = edition?;
    let (title, suffix) = crate::matching::split_balanced_trailing_parenthetical(raw)
        .or_else(|| crate::matching::split_balanced_trailing_square_group(raw))?;
    let requested_title =
        crate::matching::normalize_title_ignoring_intraword_apostrophes(requested_title);
    (!requested_title.is_empty()
        && crate::matching::normalize_title_ignoring_intraword_apostrophes(title)
            == requested_title
        && crate::matching::normalize(suffix) == crate::matching::normalize(edition))
    .then_some(title)
}

/// Require a label already present on the exact captured occurrence. The
/// generated distributor can spell out the corporate suffix on the same name.
fn captured_chart_names_distributor(track: &Track, distributor: &str) -> bool {
    let (Some(label), Some(version)) = (track.label.as_deref(), track.version.as_deref()) else {
        return false;
    };
    if track.provenance["manualFields"]["label"] == true {
        return false;
    }
    let distributor = norm(distributor);
    if distributor.is_empty()
        || !label.split('/').any(|name| {
            let name = norm(name);
            !name.is_empty()
                && (name == distributor
                    || distributor.strip_suffix(" enterprises") == Some(name.as_str()))
        })
    {
        return false;
    }
    track.provenance["rawCaptures"]
        .as_array()
        .is_some_and(|captures| {
            captures.iter().any(|row| {
                row["providerId"].as_str() == Some(track.provider_id.as_str())
                    && row["sourceUrl"].as_str() == Some(track.source_url.as_str())
                    && row["title"].as_str() == Some(track.title.as_str())
                    && row["version"].as_str() == Some(version)
                    && row["label"].as_str() == Some(label)
            })
        })
}

// A fresh distributor-generated recording corroborates the exact chart's
// two leading credits without classifying the additional names as writers
// or declaring the performer list complete.
fn captured_collaboration_matches_distributor(
    track: &Track,
    candidate: &Candidate,
    meta: &Value,
    edition: Option<&str>,
    names: &[String],
) -> bool {
    let (Some(edition), Some(id), Some(generated), [primary, partner, ..]) = (
        edition,
        candidate.id.strip_prefix("youtube:"),
        meta["youtubeGeneratedArtistCredits"].as_array(),
        names,
    ) else {
        return false;
    };
    candidate.provider == "youtube"
        && candidate.url == format!("https://www.youtube.com/watch?v={id}")
        && id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        && meta["provider"] == "youtube"
        && meta["sourceMetadataOrigin"] == "ytDlpFullInfo"
        && meta["resolvedProviderId"].as_str() == Some(id)
        && meta["identityMetadataUncertain"] != true
        && meta["channelIsVerified"] == true
        && meta["channelId"]
            .as_str()
            .is_some_and(crate::youtube_recording_metadata::channel_id)
        && meta["channel"]
            .as_str()
            .is_some_and(|name| norm_artist(name) == norm_artist(primary))
        && meta["youtubeGeneratedDistributor"]
            .as_str()
            .is_some_and(|name| captured_chart_names_distributor(track, name))
        && norm(edition) == norm(&format!("{primary} x {partner}"))
        && generated.len() == names.len()
        && generated
            .iter()
            .zip(names)
            .all(|(observed, name)| observed.as_str() == Some(name))
        && split_captured_chart_edition(&candidate.title, &track.title, Some(edition)).is_some()
        && meta["track"].as_str().is_some_and(|title| {
            split_captured_chart_edition(title, &track.title, Some(edition)).is_some()
        })
        && valid_duration(track.duration_seconds)
            .zip(valid_duration(candidate.duration_seconds))
            .zip(valid_duration(meta["duration"].as_f64()))
            .is_some_and(|((requested, actual), extracted)| {
                (requested - actual).abs() <= 1.0 && (actual - extracted).abs() < 0.001
            })
        && candidate
            .chapters
            .as_ref()
            .is_none_or(|chapters| chapters.is_empty())
        && meta["isPreview"] != true
        && meta["isFullAlbum"] != true
}

fn verified_request_catalog(track: &Track) -> bool {
    let catalog = &track.provenance["catalog"];
    let id = track.provider_id.as_str();
    let source_matches = match track.provider.as_str() {
        "musicbrainz" if catalog["provider"] == "musicbrainz" => {
            let id = id.strip_prefix("musicbrainz:").unwrap_or(id);
            catalog["verified"] == true
                && catalog["recordingId"].as_str() == Some(id)
                && track.source_url == format!("https://musicbrainz.org/recording/{id}")
        }
        "spotify" if catalog["provider"] == "spotify" => {
            catalog["verified"] == true
                && catalog["providerId"].as_str() == Some(id)
                && id.len() == 22
                && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
                && track.source_url == format!("https://open.spotify.com/track/{id}")
        }
        _ => false,
    };
    source_matches
        && track.provenance["manualFields"]["genre"] != true
        && track.provenance["manualFields"]["releaseDate"] != true
}

// Only the exact provider refresh may supply this request-local observation.
// Browser capture fields and ordinary artist lists do not become verified
// recording identifiers or closed-world performer credits through this path.
pub fn native_catalog_annotation_source(track: &Track) -> bool {
    let id = track.provider_id.as_str();
    if id.is_empty() || id.len() > 20 || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    let Ok(url) = url::Url::parse(&track.source_url) else {
        return false;
    };
    let host = match track.provider.as_str() {
        "beatport" => "www.beatport.com",
        _ => return false,
    };
    let parts = url
        .path()
        .split('/')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    url.scheme() == "https"
        && url.host_str() == Some(host)
        && url.username().is_empty()
        && url.password().is_none()
        && url.port_or_known_default() == Some(443)
        && url.query().is_none()
        && url.fragment().is_none()
        && parts.len() == 3
        && parts[0] == "track"
        && parts[2] == id
        && track.provenance["catalog"] == "beatport"
        && track.provenance["catalogProvider"] == "beatport"
        && ["id", "track_id"]
            .iter()
            .any(|key| !track.provenance["raw"][key].is_null())
        && ["id", "track_id"].iter().all(|key| {
            let value = &track.provenance["raw"][key];
            value.is_null()
                || value.as_str() == Some(id)
                || value.as_u64().is_some_and(|value| value.to_string() == id)
        })
}

fn release_month(value: &str) -> Option<(u32, u32)> {
    let parts = value.split('-').collect::<Vec<_>>();
    if !matches!(parts.len(), 2 | 3) {
        return None;
    }
    if parts[0].len() != 4
        || parts[1].len() != 2
        || parts
            .iter()
            .any(|part| part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return None;
    }
    let year = parts[0].parse::<u32>().ok()?;
    let month = parts[1].parse::<u32>().ok()?;
    if !(1..=12).contains(&month) || !(1000..=9999).contains(&year) {
        return None;
    }
    match parts.as_slice() {
        [_, _] => Some((year, month)),
        [_, _, day] => {
            if day.len() != 2 {
                return None;
            }
            let day = day.parse::<u32>().ok()?;
            let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
            let max_day = match month {
                2 if leap => 29,
                2 => 28,
                4 | 6 | 9 | 11 => 30,
                _ => 31,
            };
            (1..=max_day).contains(&day).then_some((year, month))
        }
        _ => None,
    }
}

fn annotation_release_month(value: &str) -> Option<(u32, u32)> {
    let normalized = crate::matching::normalize(value);
    let mut parts = normalized.split_whitespace();
    let month = match parts.next()? {
        "jan" | "january" => 1,
        "feb" | "february" => 2,
        "mar" | "march" => 3,
        "apr" | "april" => 4,
        "may" => 5,
        "jun" | "june" => 6,
        "jul" | "july" => 7,
        "aug" | "august" => 8,
        "sep" | "sept" | "september" => 9,
        "oct" | "october" => 10,
        "nov" | "november" => 11,
        "dec" | "december" => 12,
        _ => return None,
    };
    let year_text = parts.next()?;
    if year_text.len() != 4 || parts.next().is_some() {
        return None;
    }
    let year = year_text.parse::<u32>().ok()?;
    (1000..=9999).contains(&year).then_some((year, month))
}

fn request_catalog_annotation_matches(
    track: &Track,
    parsed: &crate::recording_identity::ParsedRecordingText,
    annotation: &crate::recording_identity::TextAnnotation,
) -> bool {
    if annotation.kind != AnnotationKind::Unresolved {
        return false;
    }
    let scoped = &track.provenance["playbackCatalogAnnotations"];
    let scoped_source: Option<Track> = serde_json::from_value(scoped.clone()).ok();
    let metadata = if verified_request_catalog(track)
        || native_catalog_annotation_source(track)
            && track.provenance["manualFields"]["genre"] != true
            && track.provenance["manualFields"]["releaseDate"] != true
    {
        track
    } else if let Some(source) = scoped_source.as_ref().filter(|source| {
        source.provider == track.provider
            && source.provider_id == track.provider_id
            && native_catalog_annotation_source(source)
            && track.provenance["manualFields"]["genre"] != true
            && track.provenance["manualFields"]["releaseDate"] != true
    }) {
        source
    } else {
        return false;
    };
    let Some(span) = parsed
        .original
        .get(annotation.span.start..annotation.span.end)
    else {
        return false;
    };
    let span = span.trim();
    let is_square = span.starts_with('[') && span.ends_with(']');
    let is_parenthetical = span.starts_with('(') && span.ends_with(')');
    if is_square {
        return metadata.genre.as_deref().is_some_and(|genre| {
            !genre.trim().is_empty()
                && crate::matching::normalize(genre)
                    == crate::matching::normalize(&annotation.value)
        });
    }
    is_parenthetical
        && metadata
            .release_date
            .as_deref()
            .and_then(release_month)
            .is_some_and(|catalog_month| {
                annotation_release_month(&annotation.value) == Some(catalog_month)
            })
}

#[derive(Debug, Default)]
struct CandidateTitleGlossMatch {
    base_title_matches: bool,
    catalog_annotations_corroborated: bool,
}

fn unresolved_candidate_gloss_matches_base_title(
    request: &PreparedRecordingEvidence,
    candidate: &PreparedRecordingEvidence,
    track: &Track,
    requested_title: &str,
    candidate_title: &str,
    label: Option<&str>,
) -> CandidateTitleGlossMatch {
    if request.texts.iter().any(|text| {
        text.parsed
            .annotations
            .iter()
            .any(|annotation| annotation.kind == AnnotationKind::Unresolved)
    }) || candidate
        .texts
        .iter()
        .any(|text| text.parsed.parsing_incomplete)
    {
        return CandidateTitleGlossMatch::default();
    }
    let requested_key = title_key(requested_title);
    // The ordinary comparison deliberately leaves unknown parenthetical text
    // attached to the title. Here we test the base title only after the exact
    // identifier/runtime gates and the single unresolved annotation check.
    let candidate_parsed = parse_recording_text(candidate_title);
    let candidate_base = caption_track_title(
        &candidate_parsed.base_title,
        requested_title,
        &candidate_parsed.base_title,
        label,
    );
    if requested_key.is_empty() || requested_key != title_key(&candidate_base) {
        return CandidateTitleGlossMatch::default();
    }
    let unknown = candidate
        .texts
        .iter()
        .filter(|text| {
            matches!(
                text.origin.field.as_str(),
                "title" | "sourceMetadata.track" | "sourceMetadata.catalogTitle"
            )
        })
        .flat_map(|text| {
            text.parsed
                .annotations
                .iter()
                .filter(|annotation| annotation.kind == AnnotationKind::Unresolved)
                .map(move |annotation| (&text.parsed, annotation))
        })
        .collect::<Vec<_>>();
    let distinct = unknown
        .iter()
        .map(|(_, annotation)| crate::matching::normalize(&annotation.value))
        .filter(|value| !value.is_empty())
        .collect::<std::collections::HashSet<_>>();
    let catalog_annotations_corroborated = !unknown.is_empty()
        && unknown.iter().all(|(parsed, annotation)| {
            request_catalog_annotation_matches(track, parsed, annotation)
        });
    CandidateTitleGlossMatch {
        // Preserve the existing, single-unresolved-gloss path. It still needs
        // its existing exact-identifier/runtime gate in the evaluator.
        base_title_matches: distinct.len() == 1 || catalog_annotations_corroborated,
        catalog_annotations_corroborated,
    }
}

fn split_credits(value: &str) -> Vec<String> {
    let mut text = value.to_owned();
    for marker in [" featuring ", " feat. ", " feat ", " ft. ", " ft ", " w/"] {
        let mut normalized = String::with_capacity(text.len());
        let mut cursor = 0;
        while cursor < text.len() {
            let next = text[cursor..].char_indices().find_map(|(offset, _)| {
                let start = cursor + offset;
                let end = start.saturating_add(marker.len());
                text.get(start..end)
                    .filter(|slice| slice.eq_ignore_ascii_case(marker))
                    .map(|_| start)
            });
            let Some(start) = next else {
                normalized.push_str(&text[cursor..]);
                break;
            };
            normalized.push_str(&text[cursor..start]);
            normalized.push(',');
            cursor = start + marker.len();
        }
        text = normalized;
    }
    text.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}
fn requested_credit_parts(artist: &str, guests: &[String]) -> Vec<String> {
    split_credits(&artist.replace(" & ", ",").replace(" and ", ","))
        .into_iter()
        .chain(guests.iter().cloned())
        .collect()
}

fn split_corroborated_credits(credit: &str, names: &[String]) -> Option<Vec<String>> {
    if names.len() < 2 {
        return None;
    }
    let observed = names
        .iter()
        .map(|name| norm_artist(name))
        .collect::<std::collections::HashSet<_>>();
    if observed.contains(&norm_artist(credit)) {
        return None;
    }
    static SEPARATORS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)[，、،×]|\s+(?:x|and|&)\s+").expect("credit separators")
    });
    let parts = SEPARATORS.split(credit).map(str::trim).collect::<Vec<_>>();
    let mut seen = std::collections::HashSet::new();
    (parts.len() > 1
        && parts.iter().all(|part| {
            let key = norm_artist(part);
            !key.is_empty() && observed.contains(&key) && seen.insert(key)
        }))
    .then(|| parts.into_iter().map(str::to_owned).collect())
}

fn named_remix_credit(version: &str, decimal_separator: char) -> Option<&str> {
    version
        .strip_suffix(" extended remix")
        .or_else(|| version.strip_suffix(" extended mix"))
        .or_else(|| version.strip_suffix(" remix"))
        .or_else(|| version.strip_suffix(" remix full vocal version"))
        .or_else(|| crate::recording_identity::numbered_remix_name(version, decimal_separator))
}

/// Early chart imports flattened performer and remixer names into one
/// comma-separated string. Reinterpret those slots only when both the
/// original import and the fresh source caption name the same full remix.
fn captured_chart_composite_remixers(
    track: &Track,
    caption: &str,
    primary_credits: &[String],
) -> Option<Vec<String>> {
    let version = track.version.as_deref()?;
    if !matches!(track.provider.as_str(), "beatport" | "traxsource")
        || track.provider_id.is_empty()
        || !track.provider_id.bytes().all(|byte| byte.is_ascii_digit())
        || track.id != format!("{}:{}", track.provider, track.provider_id)
        || track.provenance["sourceKind"] != "chart"
        || track.provenance["captureProvider"].as_str() != Some(track.provider.as_str())
        || ["artist", "artistCredits", "title", "version"]
            .iter()
            .any(|field| track.provenance["manualFields"][*field] == true)
        || !(3..=16).contains(&primary_credits.len())
    {
        return None;
    }
    let mut credit_keys = primary_credits
        .iter()
        .map(|name| norm_artist(name))
        .collect::<Vec<_>>();
    if !track
        .artist
        .split(',')
        .map(norm_artist)
        .eq(credit_keys.iter().map(String::as_str))
    {
        return None;
    }
    credit_keys.sort_unstable();
    if credit_keys.first().is_some_and(String::is_empty)
        || credit_keys.windows(2).any(|pair| pair[0] == pair[1])
    {
        return None;
    }
    // The exact provider refresh can reorder artist rows. Only permit that
    // change when its request-local observation binds the same track and mix.
    let refreshed_credit_order =
        serde_json::from_value::<Track>(track.provenance["playbackCatalogAnnotations"].clone())
            .ok()
            .is_some_and(|fresh| {
                native_catalog_annotation_source(&fresh)
                    && fresh.provider == track.provider
                    && fresh.provider_id == track.provider_id
                    && fresh.title == track.title
                    && fresh.version == track.version
                    && fresh.artist == track.artist
                    && fresh.duration_seconds == track.duration_seconds
            });
    let mut captures = track.provenance["rawCaptures"]
        .as_array()?
        .iter()
        .filter(|row| {
            row["providerId"].as_str() == Some(track.provider_id.as_str())
                && row["sourceUrl"].as_str() == Some(track.source_url.as_str())
        })
        .peekable();
    if captures.peek().is_none()
        || !captures.all(|row| {
            row["title"].as_str() == Some(track.title.as_str())
                && row["version"].as_str() == Some(version)
                && (row["artistCredits"].is_null()
                    || row["artistCredits"].as_array().is_some_and(Vec::is_empty))
                && row["artist"].as_str().is_some_and(|artist| {
                    if artist == track.artist {
                        return true;
                    }
                    if !refreshed_credit_order {
                        return false;
                    }
                    let mut captured = artist.split(',').map(norm_artist).collect::<Vec<_>>();
                    captured.sort_unstable();
                    captured == credit_keys
                })
        })
    {
        return None;
    }
    // Preserve explicit joins in both raw version labels. Generic version
    // normalization would turn an ampersand into a space, obscuring the
    // distinction between two named remixers and an atomic act name.
    let composite_credits = |label: &str| {
        let label = label.trim().to_lowercase();
        let names = split_corroborated_credits(named_remix_credit(&label, '.')?, primary_credits)?;
        let keys = names
            .iter()
            .map(|name| norm_artist(name))
            .collect::<Vec<_>>();
        Some(keys)
    };
    let request_remixers = composite_credits(version)?;
    let caption_remixers = composite_credits(&caption_semantic_version(caption)?)?;
    (request_remixers.len() < primary_credits.len() && request_remixers == caption_remixers)
        .then_some(request_remixers)
}

fn valid_artist_credit_set_alias(
    track: &Track,
    alias: &crate::recording_identity::VerifiedArtistCreditSetVariant,
) -> bool {
    let expected_provider = match alias.provider.as_str() {
        "discogs" => "discogs",
        "musicbrainz" => "musicbrainz",
        _ => return false,
    };
    let expected_scope = match alias.provider.as_str() {
        "discogs" => "exactDiscogsReleaseArtistNameVariationsOnly",
        "musicbrainz" => "musicBrainzArtistProfileNameEquivalenceOnly",
        _ => return false,
    };
    if track.provider != "catalog"
        || track.provenance["catalogProvider"] != expected_provider
        || track.provenance["releaseId"].as_str() != Some(alias.release_id.as_str())
        || alias.evidence_scope != expected_scope
        || expected_provider == "musicbrainz"
            && (!valid_musicbrainz_id(&alias.release_id)
                || track.source_url
                    != format!("https://musicbrainz.org/release/{}", alias.release_id)
                || track.provenance["sourceUrl"].as_str() != Some(track.source_url.as_str()))
        || track.version.is_some()
        || track.playback_range.is_some()
        || track.provenance["manualFields"]["artist"] == true
        || track.provenance["manualFields"]["artistCredits"] == true
        || alias.requested_credits.is_empty()
        || alias.requested_credits.len() > 16
        || alias.requested_credits.len() != alias.candidate_credits.len()
        || alias.requested_credits.len() != alias.artist_ids.len()
        || alias.artist_ids.iter().any(|id| match expected_provider {
            "discogs" => {
                id.is_empty() || id.len() > 20 || !id.bytes().all(|byte| byte.is_ascii_digit())
            }
            "musicbrainz" => !valid_musicbrainz_id(id),
            _ => true,
        })
        || alias
            .requested_credits
            .iter()
            .chain(&alias.candidate_credits)
            .any(|name| name.trim().is_empty() || name.len() > 256)
    {
        return false;
    }
    let Some(credits) = track.provenance["artistCredits"].as_array() else {
        return false;
    };
    let expected = credits
        .iter()
        .filter(|credit| {
            credit["role"]
                .as_str()
                .is_some_and(crate::recording_identity::is_primary_performer_role)
        })
        .collect::<Vec<_>>();
    if expected.len() != alias.requested_credits.len() {
        return false;
    }
    for ((requested, artist_id), credit) in alias
        .requested_credits
        .iter()
        .zip(&alias.artist_ids)
        .zip(&expected)
    {
        if crate::matching::normalize(requested)
            != crate::matching::normalize(credit["name"].as_str().unwrap_or_default())
            || credit["artist"]["provider"] != expected_provider
            || credit["artist"]["id"].as_str() != Some(artist_id.as_str())
            || expected_provider == "musicbrainz"
                && credit["sourceUrl"].as_str() != Some(track.source_url.as_str())
        {
            return false;
        }
    }
    true
}
fn valid_musicbrainz_id(value: &str) -> bool {
    let parts = value.split('-').collect::<Vec<_>>();
    parts.len() == 5
        && [8, 4, 4, 4, 12].iter().zip(parts).all(|(length, part)| {
            part.len() == *length && part.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
}
/// Composer names a server library declared separately from the performers
/// (Subsonic `contributors`/`displayComposer`, Jellyfin `People`).
fn declared_composer_names(track: &Track) -> Vec<String> {
    let provenance = &track.provenance;
    provenance["composers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .chain(
            [&provenance["composerCredits"], &provenance["artistCredits"]]
                .into_iter()
                .filter_map(Value::as_array)
                .flatten()
                .filter(|credit| {
                    credit["role"]
                        .as_str()
                        .is_some_and(|role| role.trim().eq_ignore_ascii_case("composer"))
                })
                .filter_map(|credit| credit["name"].as_str()),
        )
        .map(str::trim)
        .filter(|name| !name.is_empty() && name.len() <= 256)
        .take(16)
        .map(str::to_owned)
        .collect()
}
fn structured_primary_credits(track: &Track, fallback_artist: &str) -> Vec<String> {
    if track.provenance["manualFields"]["artist"] == true {
        // A user-edited artist supersedes the provider's older credit rows.
        // Keep the display name atomic unless separately edited credits are
        // present and demonstrably render the same complete name.
        if track.provenance["manualFields"]["artistCredits"] == true {
            if let Some(credits) = crate::recording_identity::declared_credit_names(track) {
                return credits;
            }
        }
        return (!fallback_artist.trim().is_empty())
            .then(|| vec![fallback_artist.trim().to_owned()])
            .unwrap_or_default();
    }
    let identity = RecordingIdentity::from_track(track);
    let credits = identity
        .credits
        .into_iter()
        .filter(|credit| crate::recording_identity::is_primary_performer_role(&credit.role))
        .map(|credit| credit.name)
        .filter(|name| !name.trim().is_empty())
        .collect::<Vec<_>>();
    // A structured row preserves each credited artist as an atomic name even
    // when it is not complete enough to close the request's performer set.
    if !credits.is_empty() {
        return credits;
    }
    split_credits(&fallback_artist.replace(" & ", ",").replace(" and ", ","))
}
fn requested_credit_parts_for_track(track: &Track, artist: &str, guests: &[String]) -> Vec<String> {
    structured_primary_credits(track, artist)
        .into_iter()
        .chain(guests.iter().cloned())
        .collect()
}
/// Expand a composite provider credit only when its components uniquely cover
/// the requested performer set. Exact single-act names are preserved first
/// (e.g. "Earth, Wind & Fire").
fn expanded_credits(names: &[String], expected_credits: &[String]) -> Vec<String> {
    expanded_credits_matching(names, expected_credits, false)
}
fn expanded_credits_with_spelling_variants(
    names: &[String],
    expected_credits: &[String],
) -> Vec<String> {
    expanded_credits_matching(names, expected_credits, true)
}
fn expanded_credits_matching(
    names: &[String],
    expected_credits: &[String],
    one_edit: bool,
) -> Vec<String> {
    let expected = expected_credits
        .iter()
        .map(|name| norm_artist(&name))
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>();
    let mut result = Vec::new();
    for name in names {
        let whole = norm_artist(name);
        if expected.contains(&whole) {
            result.push(name.clone());
            continue;
        }
        let pieces = split_credits(&name.replace(" & ", ",").replace(" and ", ","));
        let normalized = pieces.iter().map(|p| norm_artist(p)).collect::<Vec<_>>();
        let expected_piece = |piece: &String| {
            expected.contains(piece)
                || one_edit
                    && expected.iter().any(|name| {
                        one_edit_credit_variant(
                            &crate::recording_identity::artist_search_fold(name),
                            &crate::recording_identity::artist_search_fold(piece),
                        )
                    })
        };
        if normalized.len() > 1 && normalized.iter().all(expected_piece) {
            for piece in pieces {
                if !result
                    .iter()
                    .any(|existing| norm_artist(existing) == norm_artist(&piece))
                {
                    result.push(piece);
                }
            }
        } else {
            result.push(name.clone());
        }
    }
    result
}
fn artist_match(
    artist: &str,
    structured_primary: &[String],
    names: &[String],
    guests: &[String],
    level: MatchLevel,
    candidate_credits_complete: bool,
    request_credits_complete: bool,
    exact_recording_bound: bool,
    verified_name_alias: Option<(&str, &str)>,
    verified_credit_set_alias: Option<&crate::recording_identity::VerifiedArtistCreditSetVariant>,
) -> Comparison {
    if names.is_empty()
        || norm_artist(artist).is_empty()
        || names.iter().any(|name| norm_artist(name).is_empty())
    {
        return Comparison::Unknown;
    }
    let mut actual = names.iter().map(|s| norm_artist(s)).collect::<Vec<_>>();
    actual.sort();
    actual.dedup();
    let whole = norm_artist(artist);
    let primary = if !structured_primary.is_empty() {
        structured_primary
            .iter()
            .map(|name| norm_artist(name))
            .filter(|name| !name.is_empty())
            .collect::<Vec<_>>()
    } else if actual.contains(&whole) {
        vec![whole]
    } else {
        // Treat an ampersand as a multi-artist delimiter only when the
        // structured provider list can verify each resulting credit.
        let split = artist.replace(" & ", ",").replace(" and ", ",");
        let split_names = split_credits(&split);
        let split_norm = split_names
            .iter()
            .map(|s| norm_artist(s))
            .collect::<Vec<_>>();
        if split_norm.len() > 1 && split_norm.iter().all(|s| actual.contains(s)) {
            split_norm
        } else {
            split_credits(artist)
                .iter()
                .map(|s| norm_artist(s))
                .collect::<Vec<_>>()
        }
    };
    let mut expected = primary.clone();
    expected.extend(guests.iter().map(|s| norm_artist(s)));
    expected.sort();
    expected.dedup();
    if expected.is_empty() {
        return Comparison::Unknown;
    }
    let mut aliases = verified_name_alias
        .map(|(requested, candidate)| vec![(norm_artist(requested), norm_artist(candidate))])
        .unwrap_or_default();
    if let Some(verified) = verified_credit_set_alias {
        aliases.extend(
            verified
                .requested_credits
                .iter()
                .zip(&verified.candidate_credits)
                .map(|(requested, candidate)| (norm_artist(requested), norm_artist(candidate))),
        );
    }
    let expected = expected
        .into_iter()
        .map(|credit| {
            if actual.contains(&credit) {
                return credit;
            }
            aliases
                .iter()
                .find(|(requested, candidate)| *requested == credit && actual.contains(candidate))
                .map(|(_, candidate)| candidate.clone())
                .unwrap_or(credit)
        })
        .collect::<Vec<_>>();
    let extra_credit = actual.iter().any(|credit| !expected.contains(credit));
    let missing_requested_credit = expected.iter().any(|credit| !actual.contains(credit));
    // Candidate completeness proves the candidate's list is exhaustive. It
    // does not prove the request's artist field lists every performer. Only a
    // closed-world request can make an unrequested candidate credit a conflict.
    if request_credits_complete && extra_credit {
        return Comparison::Conflict;
    }
    if candidate_credits_complete && missing_requested_credit {
        return Comparison::Conflict;
    }
    let missing_guest = guests
        .iter()
        .map(|g| norm_artist(g))
        .any(|g| !actual.contains(&g));
    let extra_primary_credit = actual.iter().any(|a| !primary.contains(a));
    if missing_guest && extra_primary_credit {
        return Comparison::Conflict;
    }
    if missing_guest {
        return Comparison::Unknown;
    }
    if expected.len() == 1 && actual.len() > 1 && norm_artist(&names.join(", ")) == expected[0] {
        return Comparison::Agree;
    }
    if expected.iter().all(|e| actual.contains(e))
        && (!extra_credit
            || level != MatchLevel::Exact
            || exact_recording_bound
            || actual == expected
            // Exact mode still reports performer coverage when the request
            // has an open credit set. The caller will keep the result at
            // Inspect when candidate credits add unbound performers.
            || !request_credits_complete)
    {
        Comparison::Agree
    } else if level == MatchLevel::Exact
        && extra_credit
        && expected.iter().any(|credit| actual.contains(credit))
        && !request_credits_complete
        && !exact_recording_bound
    {
        Comparison::Unknown
    } else if level == MatchLevel::Exact && candidate_credits_complete {
        Comparison::Conflict
    } else if expected.iter().any(|e| actual.contains(e)) {
        Comparison::Unknown
    } else {
        Comparison::Conflict
    }
}
/// Every coarse version tag a label carries, in fixed precedence order. A
/// label can carry several ("Live Remix" is a live performance and a remix);
/// word order never decides which.
fn version_kinds(value: &str) -> Vec<String> {
    let n = norm(value);
    let words = n.split_whitespace().collect::<Vec<_>>();
    let has = |word: &str| words.contains(&word);
    let mut kinds = Vec::new();
    if has("cover") || n.starts_with("cover by ") {
        kinds.push("cover".to_owned());
    }
    if has("live") {
        kinds.push("live".to_owned());
    }
    if has("remix") {
        kinds.push("remix".to_owned());
    }
    if n.contains("radio edit") {
        kinds.push("radio edit".to_owned());
    }
    if n.contains("extended mix") {
        kinds.push("extended mix".to_owned());
    }
    for word in ["acoustic", "instrumental", "demo", "karaoke", "dub"] {
        if has(word) {
            kinds.push(word.to_owned());
        }
    }
    if matches!(
        n.as_str(),
        "a cappella"
            | "acapella"
            | "acappella"
            | "a capella"
            | "extended version"
            | "mono"
            | "stereo"
            | "sped up"
            | "slowed"
            | "slowed reverb"
            | "slowed and reverb"
    ) {
        kinds.push(n.clone());
    }
    if has("edit") && !n.contains("radio edit") {
        kinds.push("edit".to_owned());
    }
    kinds
}
/// The primary coarse kind of a version label (first by fixed precedence,
/// see [`version_kinds`]); empty for descriptive or unknown labels.
fn version_kind(value: &str) -> String {
    version_kinds(value).into_iter().next().unwrap_or_default()
}
fn difficulty_label(value: &str) -> Option<&'static str> {
    let normalized = norm(value);
    let normalized = normalized
        .strip_suffix(" difficulty")
        .unwrap_or(normalized.as_str());
    match normalized {
        "easy" => Some("easy"),
        "normal" => Some("normal"),
        "hard" => Some("hard"),
        "insane" => Some("insane"),
        "expert" => Some("expert"),
        "nightmare" => Some("nightmare"),
        "extreme" => Some("extreme"),
        _ => None,
    }
}
fn level_work(value: &str) -> Option<(String, String)> {
    let lower = value.to_ascii_lowercase();
    let after = lower.strip_prefix("level ")?;
    let count = after.chars().take_while(char::is_ascii_digit).count();
    if count == 0 {
        return None;
    }
    let level = after[..count].to_owned();
    let remainder = value["level ".len() + count..].trim_start();
    let work = remainder
        .strip_prefix('-')
        .or_else(|| remainder.strip_prefix(':'))
        .unwrap_or(remainder)
        .trim()
        .to_owned();
    (!work.is_empty()).then_some((level, work))
}
fn album_prefix_matches(album: &str, candidate_prefix: &str) -> bool {
    let album = norm(album);
    let prefix = norm(candidate_prefix);
    let album_words = album.split_whitespace().collect::<Vec<_>>();
    let prefix_words = prefix.split_whitespace().collect::<Vec<_>>();
    prefix_words.len() >= 2
        && prefix_words.len() <= album_words.len()
        && album_words[..prefix_words.len()] == prefix_words[..]
}
fn contextual_game_level_title(track: &Track, candidate: &str) -> Option<String> {
    let requested = parse_title(&track.title);
    let (requested_level, requested_work) = level_work(&requested.title)?;
    let requested_version = track.version.as_deref().or(requested.version.as_deref())?;
    let requested_difficulty = difficulty_label(requested_version)?;

    // Catalog metadata frequently writes the same level/work without the
    // dash or colon present in the requested title. Treat that spelling as
    // equivalent only when both sides parse as numbered game levels and both
    // carry the same explicit, recognized difficulty label.
    let parsed_candidate = parse_title(candidate);
    if let (Some(actual_version), Some((actual_level, actual_work))) = (
        parsed_candidate.version.as_deref(),
        level_work(&parsed_candidate.title),
    ) {
        let actual_difficulty = difficulty_label(actual_version)?;
        if actual_level == requested_level
            && actual_difficulty == requested_difficulty
            && crate::matching::normalize_title_ignoring_intraword_apostrophes(&actual_work)
                == crate::matching::normalize_title_ignoring_intraword_apostrophes(&requested_work)
        {
            return Some(format!(
                "Level {requested_level} - {requested_work} ({requested_version})"
            ));
        }
    }
    let album = track.album.as_deref()?;
    let lower = candidate.to_ascii_lowercase();
    let mut search_from = 0;
    while let Some(relative) = lower[search_from..].find("level ") {
        let start = search_from + relative;
        let end = candidate[start..]
            .find('-')
            .map(|offset| start + offset)
            .or_else(|| candidate[start..].find(':').map(|offset| start + offset))?;
        let prefix = candidate[..start].trim_end();
        if !album_prefix_matches(album, prefix) {
            search_from = start + "level ".len();
            continue;
        }
        let level_text = candidate[start..end].to_owned() + " - placeholder";
        let (level, _) = level_work(&level_text)?;
        if level != requested_level {
            return None;
        }
        let mut suffix = candidate[end + 1..].trim();
        let Some((before_difficulty, difficulty_text)) = suffix.rsplit_once('|') else {
            return None;
        };
        let actual_difficulty = difficulty_label(difficulty_text.trim())?;
        if actual_difficulty != requested_difficulty {
            return None;
        }
        suffix = before_difficulty.trim();
        if let Some((before_hint, hint)) = suffix.rsplit_once(" (by ") {
            if hint.ends_with(')') {
                suffix = before_hint.trim();
            }
        }
        let actual_work = crate::matching::normalize_title_ignoring_intraword_apostrophes(suffix);
        let expected_work =
            crate::matching::normalize_title_ignoring_intraword_apostrophes(&requested_work);
        if actual_work != expected_work {
            return None;
        }
        return Some(format!(
            "Level {requested_level} - {requested_work} ({})",
            requested.version?
        ));
    }
    None
}
fn unverified_by_credit_hint(raw: &str) -> Option<String> {
    let lower = raw.to_ascii_lowercase();
    let marker = "(by ";
    let start = lower.find(marker)? + marker.len();
    let end = raw[start..].find(')')? + start;
    let name = raw[start..end].trim();
    (!name.is_empty()).then(|| name.to_owned())
}
pub fn semantic_version(title: &str, version: &str) -> String {
    if level_work(&parse_title(title).title).is_some() {
        if let Some(difficulty) = difficulty_label(version) {
            return format!("{difficulty} difficulty");
        }
    }
    // A catalog may repeat the title's featured credit in its mix-name field.
    // That is guest evidence, not an unknown recording edition. Only suppress
    // a field consisting solely of the same already-declared guest annotation.
    let field = crate::recording_identity::parse_recording_text(&format!("Version ({version})"));
    if !field.parsing_incomplete
        && field.annotations.len() == 1
        && field.annotations[0].kind == crate::recording_identity::AnnotationKind::FeaturedCredit
    {
        let field_credit = parse_title(&format!("Version ({version})")).featured_credit;
        let title_credit = parse_title(title).featured_credit;
        if field_credit
            .as_ref()
            .zip(title_credit.as_ref())
            .is_some_and(|(a, b)| {
                crate::matching::normalize_single_artist_name(a)
                    == crate::matching::normalize_single_artist_name(b)
            })
        {
            return String::new();
        }
    }
    // Interpret recognized edition/presentation delimiters before ordinary
    // punctuation normalization loses those boundaries.
    let canonical = crate::recording_identity::canonical_version_key(version);
    let normalized = crate::matching::normalize_version_for_title(title, &canonical);
    let normalized = crate::recording_identity::canonical_version_key(&normalized);
    if matches!(
        normalized.as_str(),
        "original" | "original mix" | "original vocal" | "album version" | "main version"
    ) {
        String::new()
    } else {
        // Uploads routinely drop diacritics from remixer and edition names
        // ("Tiesto Remix" for "Tiësto Remix"); the edition identity is the
        // same, so compare version keys accent-folded.
        crate::recording_identity::search_fold(&normalized)
    }
}
fn identity_bound_catalog_title<'a>(candidate: &Candidate, meta: &'a Value) -> Option<&'a str> {
    let bound = if candidate.provider == "monochrome" {
        meta["provider"].as_str() == Some("monochrome")
            && meta["trackId"]
                .as_str()
                .is_some_and(|id| candidate.id == format!("monochrome:{id}"))
    } else {
        matches!(
            meta["provider"].as_str(),
            Some("spotify" | "apple" | "deezer")
        ) && meta["catalog"].as_bool() == Some(true)
    };
    bound
        .then(|| meta["catalogTitle"].as_str())
        .flatten()
        .filter(|title| !title.trim().is_empty())
}
fn catalog_metadata_bound(candidate: &Candidate, meta: &Value) -> bool {
    identity_bound_catalog_title(candidate, meta).is_some() && !field_artist_names(meta).is_empty()
}

fn is_youtube_channel_id(id: &str) -> bool {
    id.len() == 24
        && id.starts_with("UC")
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn official_youtube_credit_superset_source(
    candidate: &Candidate,
    meta: &Value,
    topic_full: bool,
    request_primary_credits: &[String],
) -> bool {
    if candidate.provider != "youtube" || meta["provider"].as_str() != Some("youtube") {
        return false;
    }
    let Some(video_id) = candidate
        .id
        .strip_prefix("youtube:")
        .filter(|id| !id.is_empty())
    else {
        return false;
    };
    if meta["resolvedProviderId"].as_str() != Some(video_id) {
        return false;
    }
    if topic_full {
        return true;
    }
    if meta["sourceMetadataOrigin"].as_str() != Some("ytDlpFullInfo") {
        return false;
    }
    if !meta["channelId"]
        .as_str()
        .is_some_and(is_youtube_channel_id)
    {
        return false;
    }
    let Some(channel) = meta["channel"].as_str().map(str::trim) else {
        return false;
    };
    channel.ends_with(" - Topic")
        || meta["channelIsVerified"].as_bool() == Some(true)
            && request_primary_credits
                .iter()
                .any(|primary| uploader_matches_request_artist(channel, primary))
}

fn candidate_version_is_plain(
    candidate: &Candidate,
    meta: &Value,
    actual_version: &str,
    actual_kind: &str,
    observations: &[String],
    conflicting_candidate_versions: bool,
) -> bool {
    if !actual_version.is_empty()
        || !actual_kind.is_empty()
        || !observations.is_empty()
        || conflicting_candidate_versions
    {
        return false;
    }
    const FORBIDDEN_MARKERS: [&str; 6] = ["live", "remix", "edit", "acoustic", "cover", "karaoke"];
    [
        Some(candidate.title.as_str()),
        meta["track"].as_str(),
        meta["catalogTitle"].as_str(),
        meta["version"].as_str(),
        meta["mix"].as_str(),
        meta["performanceVersion"].as_str(),
    ]
    .into_iter()
    .flatten()
    .all(|text| {
        !norm(text)
            .split_whitespace()
            .any(|word| FORBIDDEN_MARKERS.contains(&word))
    })
}

fn topic_metadata_complete(track: &Track, candidate: &Candidate, meta: &Value) -> bool {
    if candidate.provider != "youtube"
        || meta["provider"].as_str() != Some("youtube")
        || meta["identityMetadataUncertain"] == true
    {
        return false;
    }
    let video_id = candidate.id.strip_prefix("youtube:").unwrap_or_default();
    if video_id.is_empty()
        || meta["resolvedProviderId"].as_str() != Some(video_id)
        || !matches!(
            meta["sourceMetadataOrigin"].as_str(),
            Some("ytDlpCandidateMetadata" | "ytDlpFullInfo")
        )
    {
        return false;
    }
    let channel = meta["channel"].as_str().unwrap_or_default();
    let topic_artist = channel
        .trim()
        .strip_suffix(" - Topic")
        .or_else(|| channel.trim().strip_suffix("- Topic"))
        .map(str::trim)
        .unwrap_or_default();
    let channel_id = meta["channelId"].as_str().unwrap_or_default();
    if topic_artist.is_empty() || !is_youtube_channel_id(channel_id) {
        return false;
    }
    let expected_title = parse_title(&track.title).title;
    let actual_title = meta["track"].as_str().unwrap_or_default();
    if title_key(actual_title) != title_key(&expected_title)
        || norm_artist(topic_artist) != norm_artist(&track.artist)
        || norm_artist(meta["artist"].as_str().unwrap_or_default()) != norm_artist(&track.artist)
    {
        return false;
    }
    let artists = field_artist_names(meta);
    let required =
        requested_credit_parts_for_track(track, &track.artist, &guest_from_title(&track.title));
    if required.iter().any(|credit| {
        !artists
            .iter()
            .any(|name| norm_artist(name) == norm_artist(credit))
    }) {
        return false;
    }
    let expected_credit_keys = required
        .iter()
        .map(|credit| norm_artist(credit))
        .collect::<std::collections::HashSet<_>>();
    let actual_credit_keys = expanded_credits(&artists, &required)
        .iter()
        .map(|credit| norm_artist(credit))
        .collect::<std::collections::HashSet<_>>();
    if expected_credit_keys.is_empty() || expected_credit_keys != actual_credit_keys {
        return false;
    }
    let credit_line = norm(meta["descriptionCreditLine"].as_str().unwrap_or_default());
    !credit_line.is_empty()
        && credit_line.contains(&norm(&expected_title))
        && required
            .iter()
            .all(|credit| credit_line.contains(&norm(credit)))
}
fn caption_track_title(raw: &str, requested: &str, caption: &str, label: Option<&str>) -> String {
    if title_key(raw) == title_key(requested) {
        return raw.to_owned();
    }
    // Keep the literal interpretation first. A pipe presentation label can
    // only be recognized before splitting off the artist from the title.
    let sources = [raw, caption];
    let stripped = sources.into_iter().filter_map(|source| {
        crate::recording_identity::trailing_pipe_presentation(source).map(|(base, _)| base)
    });
    for source in sources.into_iter().chain(stripped) {
        for (_, suffix) in caption_splits(source, true) {
            let cleaned = suffix.trim();
            if title_key(cleaned) == title_key(requested) {
                return cleaned.to_owned();
            }
            if let Some((without_label, tail)) = cleaned.rsplit_once(" [") {
                let known = label.is_some_and(|known| {
                    tail.ends_with(']') && label_key(&tail[..tail.len() - 1]) == label_key(known)
                });
                if known && title_key(without_label.trim()) == title_key(requested) {
                    return without_label.trim().to_owned();
                }
            }
        }
    }
    raw.to_owned()
}
/// The requested credits with each credit that is missing from a caption's
/// artist prefix replaced by its unique single-edit spelling there. Used
/// only when an agreeing ISRC corroborates the recording.
fn caption_single_edit_spellings(caption: &str, expected: &[String]) -> Option<Vec<String>> {
    for (prefix, _) in caption_splits(caption, false) {
        let pieces = split_credits(&prefix.replace(" & ", ",").replace(" and ", ","));
        let mut changed = false;
        let respelled = expected
            .iter()
            .map(|credit| {
                let key = norm_artist(credit);
                if pieces.iter().any(|piece| norm_artist(piece) == key) {
                    return credit.clone();
                }
                let folded = crate::recording_identity::artist_search_fold(credit);
                let variants = pieces
                    .iter()
                    .filter(|piece| {
                        one_edit_credit_variant(
                            &folded,
                            &crate::recording_identity::artist_search_fold(piece),
                        )
                    })
                    .collect::<Vec<_>>();
                if let [variant] = variants.as_slice() {
                    changed = true;
                    variant.trim().to_owned()
                } else {
                    credit.clone()
                }
            })
            .collect::<Vec<_>>();
        if changed {
            return Some(respelled);
        }
    }
    None
}

fn caption_artist_names(
    caption: &str,
    expected_artist: &str,
    guests: &[String],
    expected_override: Option<&[String]>,
) -> Vec<String> {
    for (prefix, suffix) in caption_splits(caption, false) {
        let expected_names = expected_override
            .map(|credits| credits.to_vec())
            .unwrap_or_else(|| requested_credit_parts(expected_artist, guests));
        // A bare feature phrase in the artist field can be an atomic act
        // name (for example, "Band Featuring Friends"). Preserve that
        // whole name when no separately verified/structured credit list
        // was supplied; otherwise a caption can split the name into a
        // false main-artist/guest pair.
        let expected_is_atomic_feature_name = expected_override.is_none()
            && guests.is_empty()
            && parse_title(expected_artist).featured_credit.is_some();
        let expected = if expected_is_atomic_feature_name {
            vec![norm_artist(expected_artist)]
        } else {
            expected_names
                .into_iter()
                .map(|name| norm_artist(&name))
                .collect::<Vec<_>>()
        };
        // A structured expected credit that matches the whole caption
        // prefix is atomic, even if its proper name contains words such
        // as "Featuring" or "with".
        let prefix_is_expected_whole_credit = expected_override
            .map(|credits| {
                credits.iter().any(|credit| {
                    !credit.trim().is_empty() && norm_artist(prefix) == norm_artist(credit)
                })
            })
            .unwrap_or_else(|| {
                guests.is_empty()
                    && !expected_artist.trim().is_empty()
                    && norm_artist(prefix) == norm_artist(expected_artist)
            });
        let mut featured = if prefix_is_expected_whole_credit {
            Vec::new()
        } else {
            caption_feature_credits(prefix)
        };
        featured.extend(caption_feature_credits(suffix));
        let suffix = base_title(suffix);
        if !featured.is_empty() {
            let parts = |credit: &str| {
                // Preserve an exact whole-act spelling before interpreting
                // standalone collaboration separators, including x and ×.
                if expected.contains(&norm_artist(credit)) {
                    return vec![credit.trim().to_owned()];
                }
                split_credits(
                    &credit
                        .replace(" & ", ",")
                        .replace(" and ", ",")
                        .replace(" x ", ",")
                        .replace(" X ", ",")
                        .replace(" × ", ","),
                )
            };
            let main_prefix = caption_base_without_features(prefix);
            let mut combined = parts(&main_prefix);
            combined.extend(featured.iter().flat_map(|guest| parts(guest)));
            let mut keys = std::collections::HashSet::new();
            combined.retain(|credit| keys.insert(norm_artist(credit)));
            let expected = expected
                .into_iter()
                .collect::<std::collections::HashSet<_>>();
            if !suffix.is_empty()
                && !keys.contains("")
                && keys.len() == expected.len()
                && keys.iter().all(|credit| expected.contains(credit))
            {
                return combined;
            }
            // An explicit extra/wrong guest cannot be discarded in favor
            // of a partial prefix that happens to name the main performer.
            return Vec::new();
        }
        let prefix_credits = split_credits(&prefix.replace(" & ", ",").replace(" and ", ","));
        let credits_match = norm_artist(prefix) == norm_artist(expected_artist)
            || (prefix_credits.len() > 1
                && prefix_credits
                    .iter()
                    .map(|p| norm_artist(p))
                    .all(|p| expected.contains(&p))
                && expected
                    .iter()
                    .all(|p| prefix_credits.iter().any(|c| norm_artist(c) == *p)));
        if credits_match && !suffix.is_empty() {
            return vec![prefix.trim().to_owned()];
        }
    }
    Vec::new()
}

fn collaboration_caption_credits(prefix: &str, expected: &[String]) -> Vec<String> {
    static JOINS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)\s+(?:and|with|x|featuring|feat\.?|ft\.?)\s+|\s+w/\s*|\s*[,，/&+＋×]\s*",
        )
        .unwrap()
    });
    // Keep join punctuation inside known names. In particular, AC/DC and
    // AC / DC have different credit boundaries even after accent folding.
    let credit_key = |name: &str| {
        let joins = JOINS
            .find_iter(name)
            .map(|join| match join.as_str().trim() {
                "/" if join.as_str() != "/" => " / ".to_owned(),
                marker => marker.to_ascii_lowercase(),
            })
            .collect::<Vec<_>>();
        (crate::recording_identity::artist_search_fold(name), joins)
    };
    let mut remaining = expected
        .iter()
        .map(|name| credit_key(name))
        .collect::<std::collections::HashSet<_>>();
    let mut tail = prefix.trim();
    if remaining.len() != expected.len() || JOINS.find_iter(tail).take(65).count() > 64 {
        return Vec::new();
    }
    let mut credits = Vec::with_capacity(expected.len());
    for _ in expected {
        let longest_match = JOINS
            .find_iter(tail)
            .map(|join| (join.start(), join.end()))
            .filter(|(_, next)| *next < tail.len())
            .chain(std::iter::once((tail.len(), tail.len())))
            .filter_map(|(end, next)| {
                let name = tail[..end].trim_end();
                let key = credit_key(name);
                (!key.0.is_empty() && remaining.contains(&key)).then_some((name, next, key))
            })
            .last();
        let Some((name, next, key)) = longest_match else {
            return Vec::new();
        };
        remaining.remove(&key);
        credits.push(name.to_owned());
        tail = tail[next..].trim_start();
    }
    if tail.is_empty() && search_folded_covers_requested_credits(expected, &credits) {
        credits
    } else {
        Vec::new()
    }
}

fn presenter_caption_credits(
    prefix: &str,
    expected: &[String],
    corroborates_presenter: impl FnOnce(&str) -> bool,
) -> Vec<String> {
    static PRESENTS: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)\s+presents\s+").unwrap());
    let Some(join) = PRESENTS.find(prefix) else {
        return Vec::new();
    };
    let presenter = &prefix[..join.start()];
    let presenter_key = crate::recording_identity::artist_search_fold(presenter);
    if !expected
        .iter()
        .any(|name| crate::recording_identity::artist_search_fold(name) == presenter_key)
        || !corroborates_presenter(presenter)
    {
        return Vec::new();
    }
    collaboration_caption_credits(&format!("{presenter}, {}", &prefix[join.end()..]), expected)
}

/// Rank two already-inspectable YouTube results. Search captions and the
/// display uploader can choose which to inspect first, but cannot prove
/// recording identity. Resolved matching still requires the verified channel.
pub fn youtube_presenter_inspection_hint(track: &Track, candidate: &Candidate) -> bool {
    if candidate.provider != "youtube"
        || candidate.title.len() > 512
        || !candidate
            .title
            .as_bytes()
            .windows(b"presents".len())
            .any(|part| part.eq_ignore_ascii_case(b"presents"))
        || track
            .version
            .as_ref()
            .is_some_and(|version| !version.trim().is_empty())
        || parse_recording_text(&track.title)
            .semantic_versions()
            .next()
            .is_some()
    {
        return false;
    }
    let Some(uploader) = candidate.uploader.as_deref() else {
        return false;
    };
    let expected = crate::recording_identity::declared_credit_names(track)
        .unwrap_or_else(|| split_credits(&track.artist));
    if !(2..=16).contains(&expected.len()) {
        return false;
    }
    let title = title_key(&base_title(&track.title));
    caption_splits(&candidate.title, false).any(|(prefix, suffix)| {
        title_key(&base_title(suffix)) == title
            && guest_from_title(suffix).is_empty()
            && parse_recording_text(suffix)
                .semantic_versions()
                .next()
                .is_none()
            && !presenter_caption_credits(prefix, &expected, |presenter| {
                uploader_matches_request_artist(uploader, presenter)
            })
            .is_empty()
    })
}

/// The performers of a request, also splitting a joined "A And B" credit
/// whatever the case of the conjunction.
fn separatorless_roster(names: &[String]) -> Vec<String> {
    static JOINS: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)\s+(?:and|&)\s+|\s*,\s*").unwrap());
    names
        .iter()
        .flat_map(|name| JOINS.split(name.trim()))
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

fn separatorless_request_roster(track: &Track) -> Vec<String> {
    let names = crate::recording_identity::declared_credit_names(track)
        .unwrap_or_else(|| vec![track.artist.clone()]);
    separatorless_roster(&names)
}

/// A caption that is exactly the requested full title followed by one complete
/// requested performer name, or by the complete roster, with no separator and
/// nothing else. Returns the title as captioned, or the requested one when the
/// caption leaves out its closing bracket, and whether the caption has the
/// full title. This is only a shape: it proves neither the other performers
/// nor the recording.
fn title_then_performer_caption(track: &Track, caption: &str) -> Option<(String, bool)> {
    if caption.len() > 512
        || track
            .version
            .as_deref()
            .is_some_and(|version| !version.trim().is_empty())
        || request_has_version_marker(track)
        || !guest_from_title(&track.title).is_empty()
    {
        return None;
    }
    let fold_title = crate::recording_identity::title_search_fold;
    let fold_artist = crate::recording_identity::artist_search_fold;
    let title = fold_title(track.title.trim());
    let roster = separatorless_request_roster(track);
    let roster_keys = caption_roster_keys(&roster)?;
    // With two or more performers the description must name them all, so the
    // caption may leave out the title's closing bracket.
    let short_title = (roster_keys.len() > 1)
        .then(|| title_without_closing_gloss(&track.title))
        .flatten()
        .map(fold_title);
    let names = roster_keys.iter().collect::<Vec<_>>();
    // One-word titles and names split too many ways, and a title that itself
    // ends in a performer's name cannot be told apart from an appended credit.
    let spaced_title = format!(" {title}");
    if roster.len() > 16
        || title.split_whitespace().count() < 2
        || names.iter().any(|name| {
            name.split_whitespace().count() < 2 || spaced_title.ends_with(&format!(" {name}"))
        })
    {
        return None;
    }
    let words = strip_caption_presentation(caption.trim())
        .split_whitespace()
        .collect::<Vec<_>>();
    // A free-standing separator or bracket is some other caption form.
    let plain = |word: &&str| word.chars().next().is_some_and(char::is_alphanumeric);
    let mut matches = (1..words.len()).filter_map(|index| {
        let (left, right) = words.split_at(index);
        let (left, right) = (left.join(" "), right.join(" "));
        let performer = names.iter().any(|name| fold_artist(&right) == **name)
            || caption_roster_keys(&separatorless_roster(std::slice::from_ref(&right))).as_ref()
                == Some(&roster_keys);
        (performer
            && words[index..].first().is_some_and(plain)
            && right.chars().all(|c| {
                c.is_alphanumeric()
                    || c.is_whitespace()
                    || matches!(c, '.' | '\'' | '’' | '-' | '&' | ',')
            })
            && !left.ends_with([':', '|', ',', '-', '–', '—', '/'])
            && (fold_title(&left) == title || short_title.as_ref() == Some(&fold_title(&left))))
        .then(|| {
            if fold_title(&left) == title {
                (left, true)
            } else {
                (track.title.trim().to_owned(), false)
            }
        })
    });
    let found = matches.next()?;
    matches.next().is_none().then_some(found)
}

/// The title before a closing bracket that names the tune a parody uses:
/// "Uncle Sven Is Coming To Town (Santa Claus Is Coming To Town)". The shared
/// ending is what shows this. Any other bracket, such as a take, a part or a
/// language, may tell two recordings apart and has to be in the caption.
fn title_without_closing_gloss(title: &str) -> Option<&str> {
    let title = title.trim();
    let (base, gloss) = crate::matching::split_balanced_trailing_parenthetical(title)?;
    let base = base.trim();
    let parsed = parse_recording_text_for_match(title);
    let fold = crate::recording_identity::title_search_fold;
    let (base_key, gloss_key) = (fold(base), fold(gloss));
    let (left, right) = (
        base_key.split_whitespace().collect::<Vec<_>>(),
        gloss_key.split_whitespace().collect::<Vec<_>>(),
    );
    let shared = left
        .iter()
        .rev()
        .zip(right.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    (left.len() >= 4
        && shared >= 3
        && shared < left.len()
        && shared < right.len()
        && !gloss.chars().any(|c| c.is_ascii_digit())
        && !base.contains(['(', '['])
        && matches!(parsed.annotations.as_slice(), [only] if only.kind == AnnotationKind::Unresolved))
    .then_some(base)
}

/// The candidate runs longer than requested by more than ordinary matching
/// allows. `assess` decides by mode and options whether that is acceptable.
fn runs_longer(track: &Track, candidate_seconds: Option<f64>) -> bool {
    track
        .duration_seconds
        .zip(candidate_seconds)
        .is_some_and(|(a, b)| a > 0.0 && b.is_finite() && b > a && !runtime_close(a, b))
}

/// The one caption a source offers, or None when its fields disagree.
fn single_provider_caption<'a>(candidate: &'a Candidate, meta: &'a Value) -> Option<&'a str> {
    let field = |name: &str| meta[name].as_str().filter(|value| !value.trim().is_empty());
    let (track, catalog) = (field("track"), field("catalogTitle"));
    if track.zip(catalog).is_some_and(|(left, right)| {
        crate::matching::normalize(left) != crate::matching::normalize(right)
    }) {
        return None;
    }
    Some(track.or(catalog).unwrap_or(&candidate.title))
}

/// Worth extracting only: a flat row has no description, so it can supply
/// neither the rest of the roster nor acceptance.
pub fn youtube_title_performer_inspection_hint(track: &Track, candidate: &Candidate) -> bool {
    let empty = Value::Null;
    let meta = candidate.source_metadata.as_ref().unwrap_or(&empty);
    candidate.provider == "youtube"
        && field_artist_names(meta).is_empty()
        && single_provider_caption(candidate, meta)
            .and_then(|caption| title_then_performer_caption(track, caption))
            .is_some_and(|(_, full_title)| {
                track
                    .duration_seconds
                    .zip(candidate.duration_seconds)
                    .is_some_and(|(a, b)| runtime_close(a, b))
                    || full_title
                        && separatorless_request_roster(track).len() > 1
                        && runs_longer(track, candidate.duration_seconds)
            })
}

/// Separator-less "Title Performer" uploads. The caption names one performer;
/// with two or more requested, a description line of its own must name exactly
/// the complete roster. A single performer must also be the uploader. A
/// description that says it is another rendition refuses both.
fn separatorless_provider_caption(
    track: &Track,
    candidate: &Candidate,
    meta: &Value,
    uploader_corroborates: bool,
) -> Option<TitleFirstCaption> {
    if candidate.provider != "youtube"
        || meta["youtubeDescriptionNamesOtherPerformance"] == true
        || !field_artist_names(meta).iter().all(|name| {
            crate::recording_identity::artist_search_fold(name)
                == crate::recording_identity::artist_search_fold(&track.artist)
        })
    {
        return None;
    }
    let caption = single_provider_caption(candidate, meta)?;
    let (title, full_title) = title_then_performer_caption(track, caption)?;
    let roster = caption_roster_keys(&separatorless_request_roster(track))?;
    let seconds = candidate.duration_seconds.or(meta["duration"].as_f64());
    let close = track
        .duration_seconds
        .zip(seconds)
        .is_some_and(|(a, b)| runtime_close(a, b));
    // A longer upload whose caption has a separator is read by that instead.
    if !close
        && !(full_title
            && roster.len() > 1
            && runs_longer(track, seconds)
            && caption_splits(caption, true).next().is_none())
    {
        return None;
    }
    let corroborated = if roster.len() == 1 {
        uploader_corroborates
    } else {
        meta["sourceMetadataOrigin"] == "ytDlpFullInfo"
            && meta["youtubeDescriptionRosterLines"]
                .as_array()
                .is_some_and(|lines| {
                    lines.iter().filter_map(Value::as_str).any(|line| {
                        caption_roster_keys(&separatorless_roster(&[line.to_owned()])).as_ref()
                            == Some(&roster)
                    })
                })
    };
    corroborated.then(|| {
        // A catalog that credits each performer separately is compared name by
        // name, so the proven roster is handed over the same way, but only
        // when those credits are exactly the names the description proved.
        let credits = structured_primary_credits(track, &track.artist);
        let proven = caption_roster_keys(&separatorless_roster(&credits)).as_ref() == Some(&roster);
        TitleFirstCaption {
            title,
            artist: if proven && credits.len() > 1 {
                credits.join(", ")
            } else {
                track.artist.trim().to_owned()
            },
            corroborated: true,
            description_roster_and_longer: !close,
        }
    })
}

/// Interpret collaboration joins only between the complete requested credits.
/// Accent folding supplies comparison evidence for the source caption.
fn request_scoped_collaboration_caption(
    candidate: &Candidate,
    meta: &Value,
    expected: &[String],
    requested_title: &str,
) -> Vec<String> {
    if expected.len() < 2
        || expected.len() > 16
        || !matches!(candidate.provider.as_str(), "youtube" | "soundcloud")
        || !matches!(
            meta["sourceMetadataOrigin"].as_str(),
            Some("ytDlpCandidateMetadata" | "ytDlpFullInfo")
        )
        || !candidate
            .id
            .strip_prefix(&format!("{}:", candidate.provider))
            .is_some_and(|id| !id.is_empty() && meta["resolvedProviderId"].as_str() == Some(id))
    {
        return Vec::new();
    }
    let verified_youtube_channel = |artist: &str| {
        candidate.provider == "youtube"
            && meta["provider"] == "youtube"
            && meta["sourceMetadataOrigin"] == "ytDlpFullInfo"
            && meta["channelIsVerified"] == true
            && meta["identityMetadataUncertain"] != true
            && meta["channel"]
                .as_str()
                .is_some_and(|channel| uploader_matches_request_artist(channel, artist))
    };
    for (prefix, suffix) in caption_splits(&candidate.title, false) {
        if title_key(&base_title(suffix)) != title_key(requested_title) {
            continue;
        }
        let credits = if guest_from_title(suffix).is_empty() {
            let mut credits = collaboration_caption_credits(prefix, expected);
            if credits.is_empty() {
                // A presenter can be one of the catalog artists. Require the
                // fresh verified presenter channel and the full requested
                // lineup before interpreting "presents" as a credit boundary.
                credits = presenter_caption_credits(prefix, expected, |presenter| {
                    verified_youtube_channel(presenter)
                        && meta["channelId"]
                            .as_str()
                            .is_some_and(crate::youtube_recording_metadata::channel_id)
                });
            }
            credits
        } else if let Some((group, lineup)) =
            crate::matching::split_balanced_trailing_parenthetical(prefix)
        {
            // A group can name its members in parentheses and its guest on
            // the recording title. Use this shape only when the verified
            // channel independently corroborates the group.
            if !verified_youtube_channel(group) {
                continue;
            }
            let guests = caption_feature_credits(suffix);
            if guests.is_empty() {
                continue;
            }
            let caption = format!("{group}, {lineup}, {}", guests.join(", "));
            collaboration_caption_credits(&caption, expected)
        } else {
            continue;
        };
        if !credits.is_empty() {
            return credits;
        }
    }
    Vec::new()
}

#[derive(Debug, Clone)]
struct TitleFirstCaption {
    title: String,
    artist: String,
    corroborated: bool,
    /// Read from a separator-less caption of an upload that runs longer than
    /// ordinary matching allows.
    description_roster_and_longer: bool,
}

/// Pre-extraction plausibility of an already-inspectable candidate, lower is
/// better. It only orders candidates for the bounded extraction attempts and
/// never changes acceptance: runtime agreement, the artist's channel signal
/// (Topic or verified), album agreement and version-tag agreement.
pub fn search_plausibility_penalty(track: &Track, candidate: &Candidate) -> u8 {
    let empty = Value::Null;
    let meta = candidate.source_metadata.as_ref().unwrap_or(&empty);
    let runtime = match (
        valid_duration(track.duration_seconds),
        valid_duration(candidate.duration_seconds.or(meta["duration"].as_f64())),
    ) {
        (Some(a), Some(b)) if close(a, b) => 0,
        (Some(a), Some(b)) if (a - b).abs() <= 15.0_f64.max((a * 0.15).min(45.0)) => 3,
        (Some(_), Some(_)) => 6,
        _ => 2,
    };
    let channel = u8::from(!artist_channel_signal(candidate, meta));
    let album = match track
        .album
        .as_deref()
        .map(norm)
        .filter(|album| !album.is_empty())
    {
        Some(requested) => {
            let observed = ["album", "topicAlbum", "youtubeGeneratedAlbum"]
                .iter()
                .filter_map(|field| meta[*field].as_str())
                .map(norm)
                .filter(|album| !album.is_empty())
                .collect::<Vec<_>>();
            if observed.iter().any(|album| *album == requested) {
                0
            } else if observed.is_empty() {
                1
            } else {
                2
            }
        }
        None => 1,
    };
    let kinds = |values: Vec<String>| {
        values
            .iter()
            .flat_map(|value| version_kinds(value))
            .collect::<std::collections::BTreeSet<_>>()
    };
    let requested = kinds(
        parse_recording_text_for_match(&track.title)
            .semantic_versions()
            .map(str::to_owned)
            .chain(track.version.iter().cloned())
            .collect(),
    );
    let observed = kinds(
        [Some(candidate.title.as_str()), meta["track"].as_str()]
            .into_iter()
            .flatten()
            .flat_map(|text| {
                parse_recording_text_for_match(text)
                    .semantic_versions()
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .chain(meta["version"].as_str().map(str::to_owned))
            .collect(),
    );
    let version = if requested == observed { 0 } else { 4 };
    runtime + channel + album + version
}

pub fn request_has_version_marker(track: &Track) -> bool {
    let field_has_version = track
        .version
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .filter(|value| crate::matching::parse_runtime_only_version(value).is_none())
        .is_some_and(|value| !semantic_version(&track.title, value).is_empty());
    field_has_version
        || parse_recording_text_for_match(&track.title)
            .semantic_versions()
            .any(|version| !semantic_version(&track.title, version).is_empty())
}

pub fn candidate_has_version_marker(track: &Track, candidate: &Candidate) -> bool {
    let empty = Value::Null;
    let meta = candidate.source_metadata.as_ref().unwrap_or(&empty);
    let title_marker = [
        Some(candidate.title.as_str()),
        meta["track"].as_str(),
        meta["catalogTitle"].as_str(),
    ]
    .into_iter()
    .flatten()
    .flat_map(|text| {
        parse_recording_text_for_match(text)
            .semantic_versions()
            .map(|version| semantic_version(&track.title, version))
            .collect::<Vec<_>>()
    })
    .any(|version| !version.is_empty());
    let field_marker = ["version", "mix", "performanceVersion"]
        .into_iter()
        .filter_map(|field| meta[field].as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .any(|value| !semantic_version(&track.title, value).is_empty());
    title_marker || field_marker
}

pub fn candidate_is_official_or_verified_artist(candidate: &Candidate) -> bool {
    let empty = Value::Null;
    let meta = candidate.source_metadata.as_ref().unwrap_or(&empty);
    artist_channel_signal(candidate, meta)
}

/// The source's channel is the artist's own channel by a platform signal, not
/// by its self-chosen display name: a YouTube auto-generated "<Artist> -
/// Topic" channel or a fresh verified-channel badge.
fn artist_channel_signal(candidate: &Candidate, meta: &Value) -> bool {
    if candidate.provider != "youtube" || meta["identityMetadataUncertain"] == true {
        return false;
    }
    let topic = [
        candidate.uploader.as_deref(),
        meta["uploader"].as_str(),
        meta["channel"].as_str(),
    ]
    .into_iter()
    .flatten()
    .any(|channel| {
        channel
            .trim()
            .strip_suffix(" - Topic")
            .is_some_and(|name| !name.trim().is_empty())
    });
    let verified = meta["provider"] == "youtube"
        && meta["sourceMetadataOrigin"] == "ytDlpFullInfo"
        && meta["channelIsVerified"] == true;
    topic || verified
}

/// Folded form used to compare single credits for the stage-name rule.
fn stage_name_credit_key(name: &str) -> String {
    crate::recording_identity::artist_search_fold(&crate::matching::normalize_single_artist_name(
        name,
    ))
}

/// The family name of a lone request credit with at least two words.
fn stage_name_family_key(request_credit_parts: &[String]) -> Option<String> {
    let [credit] = request_credit_parts else {
        return None;
    };
    let key = stage_name_credit_key(credit);
    let words = key.split_whitespace().collect::<Vec<_>>();
    let family = *words.last()?;
    (words.len() >= 2 && family.chars().count() >= 3).then(|| family.to_owned())
}

fn uploader_matches_request_artist(uploader: &str, requested_artist: &str) -> bool {
    let requested = crate::recording_identity::artist_search_fold(
        &crate::matching::normalize_single_artist_name(requested_artist),
    );
    if requested.is_empty() {
        return false;
    }
    let uploader = crate::matching::normalize_single_artist_name(uploader);
    if uploader.is_empty() {
        return false;
    }
    if crate::recording_identity::artist_search_fold(&uploader) == requested {
        return true;
    }
    for suffix in [" official", " oficial", " topic"] {
        if let Some(base) = uploader.strip_suffix(suffix) {
            if !base.trim().is_empty()
                && crate::recording_identity::artist_search_fold(base.trim()) == requested
            {
                return true;
            }
        }
    }
    false
}

/// Accent-folded keys of a credit list, or None when a name repeats or folds
/// to nothing (an ambiguous roster never corroborates anything).
fn caption_roster_keys(names: &[String]) -> Option<std::collections::BTreeSet<String>> {
    let mut keys = std::collections::BTreeSet::new();
    for name in names {
        let key = crate::recording_identity::artist_search_fold(name.trim());
        if key.is_empty() || !keys.insert(key) {
            return None;
        }
    }
    Some(keys)
}

/// The complete performer roster named by a title-first caption's right-hand
/// side (presentation labels removed) plus any feature credit on its left, when
/// that roster equals the requested roster exactly. Returned joined with ", "
/// so later credit expansion sees every caption-named performer.
fn caption_roster_artist(
    left: &str,
    right: &str,
    requested: Option<&std::collections::BTreeSet<String>>,
) -> Option<String> {
    let requested = requested?;
    let right = strip_caption_presentation(right).trim();
    let mut names = requested_credit_parts(right, &[]);
    if let Some(featured) = parse_title(left).featured_credit {
        names.extend(requested_credit_parts(&featured, &[]));
    }
    let names = names
        .into_iter()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>();
    (caption_roster_keys(&names).as_ref() == Some(requested)).then(|| names.join(", "))
}

/// Interpret a provider caption for this request without rewriting provider
/// metadata. An exact title/artist reading without corroboration is only a
/// hint for Flexible matching; it cannot establish an artist credit.
fn title_first_provider_caption(
    track: &Track,
    candidate: &Candidate,
    meta: &Value,
    allow_hint: bool,
) -> Option<TitleFirstCaption> {
    if !matches!(candidate.provider.as_str(), "youtube" | "soundcloud")
        || meta["provider"]
            .as_str()
            .is_some_and(|provider| provider != candidate.provider)
        || meta["identityMetadataUncertain"] == true
        || !matches!(
            meta["sourceMetadataOrigin"].as_str(),
            Some("ytDlpCandidateMetadata" | "ytDlpFullInfo")
        )
    {
        return None;
    }
    let provider_id = candidate
        .id
        .strip_prefix(&format!("{}:", candidate.provider))?;
    if provider_id.is_empty() || meta["resolvedProviderId"].as_str() != Some(provider_id) {
        return None;
    }
    // A structured provider credit list has its own orientation and remains
    // authoritative. This rule is for otherwise unstructured captions only.
    for key in ["artists", "artistNames"] {
        if let Some(value) = meta.get(key).filter(|value| !value.is_null()) {
            match value.as_array() {
                // Providers sometimes serialize no credits as an empty list.
                // Empty is absence; nonempty arrays remain authoritative and
                // malformed shapes remain a blocker to alternate parsing.
                Some(values) if values.is_empty() => {}
                Some(_) | None => return None,
            }
        }
    }
    let requested_artist = track.artist.trim();
    let requested_artist_key = crate::recording_identity::artist_search_fold(requested_artist);
    if requested_artist_key.is_empty()
        || matches!(
            requested_artist_key.as_str(),
            "unknown" | "unknown artist" | "n a"
        )
    {
        return None;
    }
    let uploader_values = [
        candidate.uploader.as_deref(),
        meta["uploader"].as_str(),
        meta["channel"].as_str(),
    ]
    .into_iter()
    .flatten()
    .map(str::trim)
    .filter(|value| !value.is_empty())
    .collect::<Vec<_>>();
    // Two independent corroborations can orient a title-first caption: the
    // uploader is the requested act, or the right-hand side (plus any feature
    // credit on the left) names exactly the complete requested roster of two
    // or more performers. A full multi-name roster is not something a title
    // can match by accident; anything short of set equality stays unoriented.
    let uploader_corroborates = !uploader_values.is_empty()
        && uploader_values
            .iter()
            .all(|uploader| uploader_matches_request_artist(uploader, requested_artist));
    if let Some(caption) =
        separatorless_provider_caption(track, candidate, meta, uploader_corroborates)
    {
        return Some(caption);
    }
    let requested_roster = caption_roster_keys(&requested_credit_parts(requested_artist, &[]));
    let roster_corroboration_possible = requested_roster.as_ref().is_some_and(|set| set.len() >= 2);
    if !uploader_corroborates && !roster_corroboration_possible && !allow_hint {
        return None;
    }

    let track_caption = meta["track"]
        .as_str()
        .filter(|value| !value.trim().is_empty());
    let catalog_caption = meta["catalogTitle"]
        .as_str()
        .filter(|value| !value.trim().is_empty());
    if track_caption
        .zip(catalog_caption)
        .is_some_and(|(left, right)| {
            crate::matching::normalize(left) != crate::matching::normalize(right)
        })
    {
        return None;
    }
    let caption = track_caption
        .or(catalog_caption)
        .unwrap_or(&candidate.title);
    if caption.trim().is_empty() || caption.len() > 2048 {
        return None;
    }

    let requested_title = parse_title(&track.title).title;
    let requested_title_key = title_key(&requested_title);
    if requested_title_key.is_empty() {
        return None;
    }
    let mut matches = Vec::new();
    for (left, right) in caption_splits(caption, true) {
        let left = left.trim();
        let right = right.trim();
        if left.is_empty() || right.is_empty() {
            continue;
        }
        let uploader_artist_matches = uploader_corroborates
            && crate::recording_identity::artist_search_fold(right) == requested_artist_key;
        let roster_artist = if uploader_artist_matches || !roster_corroboration_possible {
            None
        } else {
            caption_roster_artist(left, right, requested_roster.as_ref())
        };
        let left_title_matches = crate::recording_identity::title_search_fold(&title_key(left))
            == crate::recording_identity::title_search_fold(&requested_title_key);
        let corroborated = uploader_artist_matches || roster_artist.is_some();
        if !left_title_matches
            || !(corroborated
                || allow_hint
                    && norm(left) == norm(&requested_title)
                    && norm_artist(right) == norm_artist(requested_artist))
        {
            continue;
        }
        // Refuse this alternate reading if the same boundary also supports
        // the ordinary artist-first orientation. That protects short or
        // identical artist/title captions from ambiguous reinterpretation.
        let left_artist_matches =
            crate::recording_identity::artist_search_fold(left) == requested_artist_key;
        let right_title_matches = crate::recording_identity::title_search_fold(&title_key(right))
            == crate::recording_identity::title_search_fold(&requested_title_key);
        if left_artist_matches && right_title_matches {
            continue;
        }
        matches.push(TitleFirstCaption {
            title: left.to_owned(),
            artist: roster_artist.unwrap_or_else(|| right.to_owned()),
            corroborated,
            description_roster_and_longer: false,
        });
    }
    if allow_hint && matches.iter().any(|caption| caption.corroborated) {
        matches.retain(|caption| caption.corroborated);
    }
    matches.dedup_by(|a, b| {
        title_key(&a.title) == title_key(&b.title)
            && crate::matching::normalize_single_artist_name(&a.artist)
                == crate::matching::normalize_single_artist_name(&b.artist)
    });
    if matches.len() != 1 {
        return None;
    }
    let orientation = matches.remove(0);
    // A singular provider artist field can itself be the caption parser's
    // mistaken left-side value. Ignore only that value or the corroborated
    // right-side artist; any third artist remains a contradiction.
    if field_artist_names(meta).iter().any(|name| {
        crate::recording_identity::artist_search_fold(name)
            != crate::recording_identity::artist_search_fold(&orientation.title)
            && crate::recording_identity::artist_search_fold(name) != requested_artist_key
    }) {
        return None;
    }
    Some(orientation)
}

fn bound_catalog_title(raw: &str, requested: &str, meta: &Value, label: Option<&str>) -> String {
    if title_key(raw) == title_key(requested) {
        return raw.to_owned();
    }
    // A canonical catalog field can itself contain a full caption, but only
    // its independently declared performers can authorize stripping a prefix.
    let credits = field_artist_names(meta).join(", ");
    if caption_artist_names(raw, &credits, &[], None).is_empty() {
        return raw.to_owned();
    }
    caption_track_title(raw, requested, raw, label)
}

fn explicit_original_cover(caption: &str, original: &str, performers: &[String]) -> bool {
    let lower = caption.to_lowercase();
    if !lower.contains("cover by") {
        return false;
    }
    let prefix = caption
        .split(['-', '–', '—', '|'])
        .next()
        .unwrap_or_default()
        .trim();
    if norm_artist(prefix) != norm_artist(original) {
        return false;
    }
    let after = lower
        .rsplit_once("cover by")
        .map(|(_, s)| s.trim().trim_end_matches([')', ']']))
        .unwrap_or_default();
    !after.is_empty()
        && performers
            .iter()
            .any(|p| norm_artist(p) == norm_artist(after))
}

#[derive(Debug, Clone)]
struct ComparisonFacts {
    release_unconfirmed: bool,
    dimensions: MatchDimensions,
    /// The artist evidence is a longer upload's description roster.
    longer_roster_caption: bool,
    /// Such an upload, or a search row that may turn out to be one.
    longer_roster_lead: bool,
    uncorroborated_title_first_caption: bool,
    proof_strength: ProofStrength,
    artists_exact: Comparison,
    artists_flexible: Comparison,
    requested_guests: Vec<String>,
    requested_performer_count: usize,
    names: Vec<String>,
    actual_version: String,
    actual_version_components: Vec<String>,
    requested_version_components: Vec<String>,
    requested_semantic: String,
    requested_version: String,
    actual_kind: String,
    requested_kind: String,
    runtime_only_version: bool,
    runtime_only_extended_label: bool,
    target_runtime: Option<f64>,
    candidate_runtime: Option<f64>,
    authoritative: bool,
    credits_complete: bool,
    verified_musicbrainz_credits_complete: bool,
    request_credits_complete: bool,
    lexical_credit_override: bool,
    exact_recording_bound: bool,
    topic_full: bool,
    topic_credit_superset_official: bool,
    topic_credit_superset_credits_covered: bool,
    generated_title_version_proof: bool,
    candidate_version_is_plain: bool,
    contextual_game_title: bool,
    requires_fresh_credit_evidence: bool,
    linked: bool,
    explicit_alt: bool,
    full_album_content: bool,
    cover_evidence: bool,
    catalog_id_conflict: bool,
    preview_too_short: bool,
    complete_single_recording: bool,
    complete_fresh_extractor_recording: bool,
    restricted: bool,
    search_music_catalog: bool,
    unresolved_annotation: bool,
    unresolved_candidate_title_gloss: bool,
    catalog_annotation_title_gloss: bool,
    captured_distributor_collaboration: bool,
    empty_title: bool,
    empty_artist: bool,
    conflicting_request_versions: bool,
    conflicting_candidate_versions: bool,
    request_identifier_conflict: bool,
    parsing_incomplete: bool,
    incomplete_parsing_sources: Vec<String>,
    unverified_credit_hint: bool,
    filename_observations_used: bool,
    accent_folded_performer_match: bool,
    stage_name_credit_match: bool,
    missing_performers: Vec<String>,
    extra_performers: Vec<String>,
    scoped_artist_credit_set_alias: Option<ScopedArtistCreditSetAliasEvidence>,
    /// Fresh, source-bound release fields name the requested release.
    same_release: bool,
}

#[derive(Debug, Clone)]
pub struct PreparedMatchInput {
    request: PreparedRecordingEvidence,
    candidate: PreparedRecordingEvidence,
    facts: ComparisonFacts,
}
impl PreparedMatchInput {
    pub fn request_evidence(&self) -> &PreparedRecordingEvidence {
        &self.request
    }
    pub fn candidate_evidence(&self) -> &PreparedRecordingEvidence {
        &self.candidate
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ComparedEvidence {
    pub dimensions: MatchDimensions,
    pub proof_strength: ProofStrength,
    pub runtime_delta_seconds: Option<f64>,
    pub missing_performers: Vec<String>,
    pub extra_performers: Vec<String>,
    pub unresolved_annotations: Vec<AnnotationObservation>,
    pub identifier_conflict: bool,
    pub complete_performer_credits: bool,
    pub requested_performer_credits_complete: bool,
    #[serde(default)]
    pub accent_folded_performer_match: bool,
    /// The candidate credits only the request artist's family name (a stage
    /// name such as "HAUSER" for "Stjepan Hauser"), accepted under the
    /// guarded official-release rule.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stage_name_credit_match: bool,
    pub scoped_artist_name_alias: Option<ScopedArtistNameAliasEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scoped_artist_credit_set_alias: Option<ScopedArtistCreditSetAliasEvidence>,
    pub parsing_incomplete: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub incomplete_parsing_sources: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub topic_credit_superset: bool,
    pub conflicting_version_observations: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording_scoped_runtime_variant: Option<RecordingScopedRuntimeVariantEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording_scoped_credit_variant: Option<RecordingScopedCreditVariantEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording_scoped_isrc_membership: Option<RecordingScopedIsrcMembershipEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording_scoped_title_alias: Option<RecordingScopedTitleAliasEvidence>,
    /// The title comparison is Unknown only because the candidate title
    /// carries one unclassified annotation (for example "[Lyric Video]" or
    /// "(KOR/ENG)"); its base title equals the requested title. Metadata
    /// uncertainty, never a title conflict.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub base_title_agrees_beside_unresolved_annotation: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RecordingScopedIsrcMembershipEvidence {
    pub recording_id: String,
    pub release_id: String,
    pub requested_isrc: Option<String>,
    pub selected_isrc: String,
    pub source_isrcs: Vec<String>,
    pub authority: RecordingScopedIsrcAuthority,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RecordingScopedTitleAliasEvidence {
    pub recording_id: String,
    pub release_id: String,
    pub isrc: String,
    pub requested_title: String,
    pub recording_title: String,
    pub release_track_title: String,
    pub candidate_title: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum RecordingScopedIsrcAuthority {
    VerifiedMusicBrainzOccurrence,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RecordingScopedCreditVariantEvidence {
    pub recording_id: String,
    pub release_id: String,
    pub isrc: String,
    pub requested_artist_credit: String,
    pub release_artist_credit: String,
    pub release_artist_names: Vec<String>,
    pub release_artist_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RecordingScopedRuntimeVariantEvidence {
    pub recording_id: String,
    pub release_id: String,
    pub isrc: String,
    pub recording_title: String,
    pub release_track_title: String,
    pub requested_artist_credit: String,
    pub release_artist_credit: String,
    pub requested_runtime_seconds: Option<f64>,
    pub release_runtime_seconds: f64,
    pub candidate_runtime_seconds: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ScopedArtistNameAliasEvidence {
    pub requested_name: String,
    pub candidate_primary_name: String,
    pub musicbrainz_artist_id: String,
    /// This establishes name equivalence only; it is not a recording or
    /// complete-credit identity proof.
    pub evidence_scope: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ScopedArtistCreditSetAliasEvidence {
    pub provider: String,
    pub release_id: String,
    pub requested_credits: Vec<String>,
    pub candidate_credits: Vec<String>,
    pub artist_ids: Vec<String>,
    pub evidence_scope: String,
}

fn prepare_observations(
    track: &Track,
    candidate: &Candidate,
    captured_edition: Option<&str>,
) -> (PreparedRecordingEvidence, PreparedRecordingEvidence) {
    let source_metadata = candidate.source_metadata.as_ref().unwrap_or(&Value::Null);
    let filename_observations = verified_soulseek_filename_observations(candidate, source_metadata);
    let empty_metadata = Value::Null;
    let meta = if filename_observations.is_some() {
        &empty_metadata
    } else {
        source_metadata
    };
    let caption_orientation = filename_observations
        .is_none()
        .then(|| title_first_provider_caption(track, candidate, meta, false))
        .flatten();
    let known_label = track.label.as_deref().or(meta["label"].as_str());
    let parse_text = |raw: &str| {
        let mut parsed = parse_recording_text_for_match(raw);
        for annotation in &mut parsed.annotations {
            if annotation.kind == AnnotationKind::Unresolved
                && known_label.is_some_and(|label| {
                    !label_key(label).is_empty() && label_key(label) == label_key(&annotation.value)
                })
            {
                annotation.kind = AnnotationKind::EstablishedLabel;
            }
        }
        parsed
    };
    let parse_candidate_title = |raw: &str| {
        let mut parsed = parse_text(raw);
        // The exact chart gives this otherwise ambiguous suffix edition meaning.
        // Keep the original caption and do not change performer or source proof.
        if split_captured_chart_edition(raw, &track.title, captured_edition).is_some() {
            if let Some(annotation) = parsed.annotations.last_mut() {
                if annotation.kind == AnnotationKind::Unresolved {
                    annotation.kind = AnnotationKind::SemanticVersion;
                }
            }
        }
        parsed
    };
    let request_group = format!("request:{}:{}", track.provider, track.provider_id);
    let candidate_group = format!("candidate:{}:{}", candidate.provider, candidate.id);
    let origin = |field: &str, source_group: &str, authority| EvidenceOrigin {
        field: field.to_owned(),
        source_group: source_group.to_owned(),
        authority,
    };
    let mut request = PreparedRecordingEvidence::default();
    let mut actual = PreparedRecordingEvidence::default();
    for (field, text) in [
        ("title", Some(track.title.as_str())),
        ("version", track.version.as_deref()),
    ] {
        if let Some(text) = text {
            request.texts.push(TextObservation {
                origin: origin(field, &request_group, EvidenceAuthority::RequestMetadata),
                parsed: parse_text(text),
            });
        }
    }
    let identity = RecordingIdentity::from_track(track);
    let manual_isrc = track.provenance["manualFields"]["isrc"].as_bool() == Some(true);
    for (field, raw, active) in [
        ("isrc", track.isrc.as_deref(), true),
        (
            "provenance.remoteCatalog.isrc",
            track.provenance["remoteCatalog"]["isrc"].as_str(),
            !manual_isrc,
        ),
        (
            "provenance.recordingContext.isrc",
            track.provenance["recordingContext"]["isrc"].as_str(),
            !manual_isrc,
        ),
        (
            "provenance.recognitionIdentifiers.isrc",
            track.provenance["recognitionIdentifiers"]["isrc"].as_str(),
            !manual_isrc,
        ),
    ] {
        if let Some(value) = raw.and_then(normalize_isrc) {
            request.identifiers.push(IdentifierObservation {
                origin: origin(field, &request_group, EvidenceAuthority::RequestMetadata),
                kind: "isrc".into(),
                value,
                active,
            });
        }
    }
    if let Some(recording_id) = identity.recording_id {
        request.identifiers.push(IdentifierObservation {
            origin: origin(
                "provenance.recordingId",
                &request_group,
                EvidenceAuthority::RequestMetadata,
            ),
            kind: "recordingId".into(),
            value: recording_id,
            active: true,
        });
    }
    if identity.credits.is_empty() {
        let key = norm_artist(&track.artist);
        request.performers.push(PerformerObservation {
            origin: origin("artist", &request_group, EvidenceAuthority::RequestMetadata),
            name: track.artist.clone(),
            normalized_key: (!key.is_empty()).then_some(key),
            role: "performer".into(),
            complete: false,
        });
    } else {
        for credit in identity.credits {
            let key = norm_artist(&credit.name);
            request.performers.push(PerformerObservation {
                origin: origin(
                    "provenance.recordingContext.artistCredits",
                    &request_group,
                    EvidenceAuthority::RequestMetadata,
                ),
                name: credit.name,
                normalized_key: (!key.is_empty()).then_some(key),
                role: credit.role,
                complete: identity.credits_complete,
            });
        }
    }
    if let Some(seconds) = valid_duration(track.duration_seconds) {
        request.durations.push(DurationObservation {
            origin: origin(
                "durationSeconds",
                &request_group,
                EvidenceAuthority::RequestMetadata,
            ),
            seconds,
        });
    }

    if let Some(observations) = &filename_observations {
        actual.texts.push(TextObservation {
            origin: origin(
                "sourceMetadata.filenameObservations.normalizedTitle",
                &candidate_group,
                EvidenceAuthority::UploaderCaption,
            ),
            parsed: parse_text(&observations.normalized_title),
        });
        if let Some((title, credits)) =
            title_first_filename_caption(track, &observations.normalized_title)
        {
            actual.texts.push(TextObservation {
                origin: origin(
                    "sourceMetadata.filenameObservations.titleFirstTitle",
                    &candidate_group,
                    EvidenceAuthority::UploaderCaption,
                ),
                parsed: parse_text(&title),
            });
            for credit in credits {
                let key = norm_artist(&credit);
                actual.performers.push(PerformerObservation {
                    origin: origin(
                        "sourceMetadata.filenameObservations.titleFirstCredit",
                        &candidate_group,
                        EvidenceAuthority::UploaderCaption,
                    ),
                    name: credit,
                    normalized_key: (!key.is_empty()).then_some(key),
                    role: "performer".into(),
                    complete: false,
                });
            }
        }
        if let Some(artist) = &observations.folder_artist {
            let key = norm_artist(artist);
            actual.performers.push(PerformerObservation {
                origin: origin(
                    "sourceMetadata.filenameObservations.folderArtist",
                    &candidate_group,
                    EvidenceAuthority::UploaderCaption,
                ),
                name: artist.clone(),
                normalized_key: (!key.is_empty()).then_some(key),
                role: "performer".into(),
                complete: false,
            });
        }
    } else {
        actual.texts.push(TextObservation {
            origin: origin(
                "title",
                &candidate_group,
                EvidenceAuthority::UploaderCaption,
            ),
            parsed: parse_candidate_title(&candidate.title),
        });
    }
    if let Some(orientation) = &caption_orientation {
        actual.texts.push(TextObservation {
            origin: origin(
                "sourceMetadata.requestCorroboratedCaptionTitle",
                &candidate_group,
                EvidenceAuthority::UploaderCaption,
            ),
            parsed: parse_text(&orientation.title),
        });
        let key = norm_artist(&orientation.artist);
        actual.performers.push(PerformerObservation {
            origin: origin(
                "sourceMetadata.requestCorroboratedCaptionArtist",
                &candidate_group,
                EvidenceAuthority::UploaderCaption,
            ),
            name: orientation.artist.clone(),
            normalized_key: (!key.is_empty()).then_some(key),
            role: "performer".into(),
            complete: false,
        });
    }
    for field in [
        "track",
        "catalogTitle",
        "version",
        "mix",
        "performanceVersion",
    ] {
        if let Some(text) = meta[field].as_str() {
            actual.texts.push(TextObservation {
                origin: origin(
                    &format!("sourceMetadata.{field}"),
                    &candidate_group,
                    if identity_bound_catalog_title(candidate, meta).is_some() {
                        EvidenceAuthority::ProviderCatalog
                    } else {
                        EvidenceAuthority::ProviderMetadata
                    },
                ),
                parsed: if matches!(field, "track" | "catalogTitle") {
                    parse_candidate_title(text)
                } else {
                    parse_text(text)
                },
            });
        }
    }
    let names = if caption_orientation.is_some() {
        Vec::new()
    } else {
        field_artist_names(meta)
    };
    // Indexed artist arrays and counts are retrieval metadata, not a closed-
    // world assertion about every credited performer on the recording.
    // Monochrome IDs and artistCount are deliberately insufficient.
    let complete = explicit_performer_credit_completeness(candidate, meta);
    for name in names {
        let key = norm_artist(&name);
        actual.performers.push(PerformerObservation {
            origin: origin(
                "sourceMetadata.artists",
                &candidate_group,
                EvidenceAuthority::ProviderMetadata,
            ),
            name,
            normalized_key: (!key.is_empty()).then_some(key),
            role: "performer".into(),
            complete,
        });
    }
    for field in ["isrc", "recordingId", "workId"] {
        if let Some(raw) = meta[field].as_str() {
            let value = if field == "isrc" {
                normalize_isrc(raw)
            } else {
                (!raw.trim().is_empty()).then(|| raw.to_owned())
            };
            if let Some(value) = value {
                actual.identifiers.push(IdentifierObservation {
                    origin: origin(
                        &format!("sourceMetadata.{field}"),
                        &candidate_group,
                        EvidenceAuthority::ProviderMetadata,
                    ),
                    kind: field.into(),
                    value,
                    active: true,
                });
            }
        }
    }
    for (field, value) in [
        ("durationSeconds", candidate.duration_seconds),
        ("sourceMetadata.duration", meta["duration"].as_f64()),
    ] {
        if let Some(seconds) = valid_duration(value) {
            actual.durations.push(DurationObservation {
                origin: origin(field, &candidate_group, EvidenceAuthority::ProviderMetadata),
                seconds,
            });
        }
    }
    (request, actual)
}

pub fn prepare(track: &Track, candidate: &Candidate) -> PreparedMatchInput {
    prepare_with_primary_credit_override(track, candidate, None, false, None, None)
}

/// Prepare comparison facts from an exact-recording-bound release rendering
/// while retaining the untouched source observations as evidence.
fn prepare_with_primary_credit_override(
    track: &Track,
    candidate: &Candidate,
    primary_credit_override: Option<&[String]>,
    recording_scoped_title_alias: bool,
    verified_name_alias: Option<(&str, &str)>,
    verified_credit_set_alias: Option<&crate::recording_identity::VerifiedArtistCreditSetVariant>,
) -> PreparedMatchInput {
    prepare_with_primary_credit_override_and_mode(
        track,
        candidate,
        primary_credit_override,
        recording_scoped_title_alias,
        verified_name_alias,
        verified_credit_set_alias,
        false,
    )
}

fn prepare_with_lexical_credit_override(
    track: &Track,
    candidate: &Candidate,
    lexical_credit_override: &[String],
) -> PreparedMatchInput {
    prepare_with_primary_credit_override_and_mode(
        track,
        candidate,
        Some(lexical_credit_override),
        false,
        None,
        None,
        true,
    )
}

fn prepare_with_primary_credit_override_and_mode(
    track: &Track,
    candidate: &Candidate,
    primary_credit_override: Option<&[String]>,
    recording_scoped_title_alias: bool,
    verified_name_alias: Option<(&str, &str)>,
    verified_credit_set_alias: Option<&crate::recording_identity::VerifiedArtistCreditSetVariant>,
    lexical_credit_override: bool,
) -> PreparedMatchInput {
    let track = &crate::matching::chart_playback_identity(track);
    let single_title =
        crate::classical_movement_title::without_repeated_work(&track.title).map(|title| Track {
            title: title.to_owned(),
            ..Track::clone(track)
        });
    let track = single_title.as_ref().unwrap_or(track);
    crate::match_observation::observe_match(crate::match_observation::MatchPhase::Prepare, || {
        let captured_edition = captured_traxsource_collaboration_edition(track);
        let (request, candidate_evidence) =
            prepare_observations(track, candidate, captured_edition);
        let facts = build_comparison(
            track,
            candidate,
            &request,
            &candidate_evidence,
            captured_edition,
            primary_credit_override,
            recording_scoped_title_alias,
            verified_name_alias,
            verified_credit_set_alias,
            lexical_credit_override,
        );
        PreparedMatchInput {
            request,
            candidate: candidate_evidence,
            facts,
        }
    })
}
/// Facts and proof are independent of user-selected permissiveness and stage.
pub fn compare_prepared(input: &PreparedMatchInput) -> ComparedEvidence {
    let facts = &input.facts;
    ComparedEvidence {
        dimensions: facts.dimensions.clone(),
        proof_strength: facts.proof_strength,
        runtime_delta_seconds: facts
            .target_runtime
            .zip(facts.candidate_runtime)
            .map(|(a, b)| b - a),
        missing_performers: facts.missing_performers.clone(),
        extra_performers: facts.extra_performers.clone(),
        unresolved_annotations: input
            .request
            .texts
            .iter()
            .chain(&input.candidate.texts)
            .flat_map(|text| {
                text.parsed
                    .annotations
                    .iter()
                    .filter(|a| a.kind == AnnotationKind::Unresolved)
                    .map(|annotation| AnnotationObservation {
                        origin: text.origin.clone(),
                        annotation: annotation.clone(),
                    })
            })
            .collect(),
        identifier_conflict: facts.request_identifier_conflict
            || facts.dimensions.isrc == Comparison::Conflict
            || facts.catalog_id_conflict,
        complete_performer_credits: facts.credits_complete && !facts.names.is_empty(),
        requested_performer_credits_complete: facts.request_credits_complete,
        accent_folded_performer_match: facts.accent_folded_performer_match,
        stage_name_credit_match: facts.stage_name_credit_match,
        scoped_artist_name_alias: None,
        scoped_artist_credit_set_alias: facts.scoped_artist_credit_set_alias.clone(),
        parsing_incomplete: facts.parsing_incomplete,
        incomplete_parsing_sources: facts.incomplete_parsing_sources.clone(),
        topic_credit_superset: false,
        conflicting_version_observations: facts.conflicting_request_versions
            || facts.conflicting_candidate_versions,
        recording_scoped_runtime_variant: None,
        recording_scoped_credit_variant: None,
        recording_scoped_isrc_membership: None,
        recording_scoped_title_alias: None,
        base_title_agrees_beside_unresolved_annotation: facts.dimensions.title
            == Comparison::Unknown
            && facts.unresolved_annotation
            && facts.unresolved_candidate_title_gloss
            && !facts.empty_title
            && !facts.parsing_incomplete,
    }
}

fn conflicting_soundtrack_works(
    request: &PreparedRecordingEvidence,
    candidate: &PreparedRecordingEvidence,
) -> bool {
    let requested = request
        .texts
        .iter()
        .filter(|text| text.origin.field == "title")
        .flat_map(|text| text.parsed.soundtrack_work_keys())
        .collect::<Vec<_>>();
    if requested.is_empty() {
        return false;
    }
    let mut actual = candidate
        .texts
        .iter()
        .filter(|text| {
            matches!(
                text.origin.field.as_str(),
                "title"
                    | "sourceMetadata.track"
                    | "sourceMetadata.catalogTitle"
                    | "sourceMetadata.requestCorroboratedCaptionTitle"
                    | "sourceMetadata.filenameObservations.normalizedTitle"
            )
        })
        .flat_map(|text| text.parsed.soundtrack_work_keys())
        .peekable();
    actual.peek().is_some() && !actual.any(|work| requested.contains(&work))
}

/// Parse a release day as (year, month?, day?) from "YYYY", "YYYY-MM",
/// "YYYY-MM-DD" or an RFC 3339 timestamp's date part.
fn release_day_parts(value: &str) -> Option<(u32, Option<u32>, Option<u32>)> {
    let date = value.trim().split('T').next()?;
    let mut parts = date.split('-');
    let number = |part: &str, len: usize| {
        (part.len() == len && part.bytes().all(|byte| byte.is_ascii_digit()))
            .then(|| part.parse::<u32>().ok())
            .flatten()
    };
    let year = number(parts.next()?, 4)?;
    let month = match parts.next() {
        Some(part) => Some(number(part, 2).filter(|month| (1..=12).contains(month))?),
        None => None,
    };
    let day = match parts.next() {
        Some(part) => Some(number(part, 2).filter(|day| (1..=31).contains(day))?),
        None => None,
    };
    if parts.next().is_some() || month.is_none() && day.is_some() {
        return None;
    }
    Some((year, month, day))
}

/// Agree to the coarser precision of the two release days.
fn release_days_agree(requested: &str, observed: &str) -> bool {
    let (Some(a), Some(b)) = (release_day_parts(requested), release_day_parts(observed)) else {
        return false;
    };
    a.0 == b.0
        && a.1.zip(b.1).is_none_or(|(x, y)| x == y)
        && a.2.zip(b.2).is_none_or(|(x, y)| x == y)
}

/// The freshly extracted, source-ID-bound YouTube release block (distributor
/// album line and "Released on" date, both validated against the description
/// at extraction) names the requested release: normalised album titles agree
/// and, when both sides carry a release date, so do the dates. This is release
/// evidence only; title, runtime and performer agreement are checked by policy.
fn fresh_same_release_evidence(track: &Track, candidate: &Candidate) -> bool {
    let Some(meta) = candidate.source_metadata.as_ref() else {
        return false;
    };
    let Some(requested_album) = track
        .album
        .as_deref()
        .map(norm)
        .filter(|album| !album.is_empty())
    else {
        return false;
    };
    let source_bound = candidate.provider == "youtube"
        && meta["provider"] == "youtube"
        && meta["sourceMetadataOrigin"] == "ytDlpFullInfo"
        && meta["identityMetadataUncertain"] != true
        && meta["isPreview"] != true
        && meta["isFullAlbum"] != true
        && candidate
            .id
            .strip_prefix("youtube:")
            .is_some_and(|id| !id.is_empty() && meta["resolvedProviderId"].as_str() == Some(id))
        && !candidate
            .chapters
            .as_ref()
            .is_some_and(|chapters| !chapters.is_empty());
    if !source_bound {
        return false;
    }
    // `youtubeMusicAlbumPosition` is set only after the video was found at
    // the requested position of the requested YouTube Music album page.
    let albums = ["topicAlbum", "youtubeGeneratedAlbum"]
        .iter()
        .filter_map(|field| meta[*field].as_str())
        .chain(meta["youtubeMusicAlbumPosition"]["album"].as_str())
        .collect::<Vec<_>>();
    if albums.is_empty() || albums.iter().any(|album| norm(album) != requested_album) {
        return false;
    }
    let requested_date = track
        .release_date
        .as_deref()
        .map(str::trim)
        .filter(|date| !date.is_empty());
    let observed_dates = ["topicReleaseDate", "youtubeGeneratedReleaseDate"]
        .iter()
        .filter_map(|field| meta[*field].as_str())
        .collect::<Vec<_>>();
    match requested_date {
        Some(requested) => observed_dates
            .iter()
            .all(|observed| release_days_agree(requested, observed)),
        None => true,
    }
}

/// A classical work title ("Ballade No. 3 op. 47") on a known release: the
/// same performer has often recorded it several times, so title, performer and
/// length do not say which recording an upload is. The release does.
pub fn classical_release_decides(track: &Track) -> bool {
    track
        .album
        .as_deref()
        .is_some_and(|album| !album.trim().is_empty())
        && crate::classical_work_title::work_search_title(
            &track.title,
            std::slice::from_ref(&track.artist),
        )
        .is_some()
}

/// The upload's source names the requested release, in any of its fields.
pub fn classical_release_confirmed(track: &Track, candidate: &Candidate) -> bool {
    let (Some(requested), Some(meta)) =
        (track.album.as_deref(), candidate.source_metadata.as_ref())
    else {
        return false;
    };
    [
        &meta["album"],
        &meta["topicAlbum"],
        &meta["youtubeGeneratedAlbum"],
        &meta["catalogAlbum"],
        &meta["youtubeMusicAlbumPosition"]["album"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    .any(|observed| crate::classical_work_title::release_titles_agree(requested, observed))
}

fn build_comparison(
    track: &Track,
    candidate: &Candidate,
    request_evidence: &PreparedRecordingEvidence,
    candidate_evidence: &PreparedRecordingEvidence,
    captured_edition: Option<&str>,
    primary_credit_override: Option<&[String]>,
    recording_scoped_title_alias: bool,
    verified_name_alias: Option<(&str, &str)>,
    verified_credit_set_alias: Option<&crate::recording_identity::VerifiedArtistCreditSetVariant>,
    lexical_credit_override: bool,
) -> ComparisonFacts {
    let request_identity = RecordingIdentity::from_track(track);
    let manual_artist_override_supersedes_imported_credits =
        track.provenance["manualFields"]["artist"] == true
            && track.provenance["manualFields"]["artistCredits"] != true;
    let request_credit_source_uncertain =
        request_identity.credits_uncertain && !manual_artist_override_supersedes_imported_credits;
    let verified_credit_set_alias =
        verified_credit_set_alias.filter(|alias| valid_artist_credit_set_alias(track, alias));
    let source_metadata = candidate.source_metadata.as_ref().unwrap_or(&Value::Null);
    let filename_observations = verified_soulseek_filename_observations(candidate, source_metadata);
    let empty_metadata = Value::Null;
    let meta = if filename_observations.is_some() {
        &empty_metadata
    } else {
        source_metadata
    };
    let provider_caption = filename_observations
        .is_none()
        .then(|| title_first_provider_caption(track, candidate, meta, true))
        .flatten();
    let caption_orientation = provider_caption
        .as_ref()
        .filter(|caption| caption.corroborated);
    let caption_title = filename_observations
        .as_ref()
        .map(|observations| observations.normalized_title.as_str())
        .unwrap_or(&candidate.title);
    let request_title = parse_title(&track.title);
    let canonical_catalog = identity_bound_catalog_title(candidate, meta);
    let raw_candidate = canonical_catalog
        .or_else(|| meta["track"].as_str())
        .or_else(|| meta["catalogTitle"].as_str())
        .or_else(|| {
            filename_observations
                .as_ref()
                .map(|value| value.normalized_title.as_str())
        })
        .unwrap_or(&candidate.title);
    let wanted_title = base_title(&request_title.title);
    let title_first_caption = filename_observations.as_ref().and_then(|observations| {
        title_first_filename_caption(track, &observations.normalized_title)
    });
    let known_label = track.label.as_deref().or(meta["label"].as_str());
    let contextual_candidate = caption_orientation
        .as_ref()
        .map(|orientation| orientation.title.as_str())
        .unwrap_or(raw_candidate);
    let contextual_title = contextual_game_level_title(track, contextual_candidate).or_else(|| {
        if canonical_catalog.is_none() {
            contextual_game_level_title(
                track,
                caption_orientation
                    .as_ref()
                    .map(|orientation| orientation.title.as_str())
                    .unwrap_or(caption_title),
            )
        } else {
            None
        }
    });
    let contextual_game_title = contextual_title.is_some();
    let candidate_title = contextual_title
        .or_else(|| {
            caption_orientation
                .as_ref()
                .map(|orientation| orientation.title.clone())
        })
        .or_else(|| title_first_caption.as_ref().map(|(title, _)| title.clone()))
        .or_else(|| {
            split_captured_chart_edition(raw_candidate, &track.title, captured_edition)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| {
            if canonical_catalog.is_some() {
                bound_catalog_title(raw_candidate, &wanted_title, meta, known_label)
            } else {
                caption_track_title(raw_candidate, &wanted_title, caption_title, known_label)
            }
        });
    let catalog_version = track
        .version
        .as_deref()
        .filter(|value| !value.trim().is_empty());
    let printed_runtime = catalog_version.and_then(crate::matching::parse_runtime_only_version);
    let requested_version = catalog_version
        .filter(|_| printed_runtime.is_none())
        .or(request_title.version.as_deref())
        .unwrap_or("");
    let observations = prepared_semantic_observations(
        candidate_evidence,
        &wanted_title,
        &candidate_title,
        known_label,
    );
    let request_observations =
        prepared_semantic_observations(request_evidence, &wanted_title, &track.title, known_label);
    let conflicting_candidate_versions = conflicting_semantic_observations(&observations);
    let conflicting_request_versions = conflicting_semantic_observations(&request_observations);
    let mut actual_version = if let Some(orientation) = &caption_orientation {
        meta["version"]
            .as_str()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| {
                meta["mix"]
                    .as_str()
                    .filter(|value| !value.trim().is_empty())
            })
            .map(str::to_owned)
            .or_else(|| caption_semantic_version(&orientation.title))
            .unwrap_or_default()
    } else {
        candidate_version(meta, &candidate_title, known_label)
    };
    if !conflicting_candidate_versions && !observations.is_empty() {
        actual_version = observations.join(" ");
    }
    if actual_version == "presentation video" {
        actual_version.clear();
    }
    let requested_semantic = if request_observations.is_empty() {
        semantic_version(&track.title, requested_version)
    } else {
        request_observations.join(" ")
    };
    let actual_semantic = if conflicting_candidate_versions || observations.is_empty() {
        semantic_version(&candidate_title, &actual_version)
    } else {
        observations.join(" ")
    };
    let components = |values: Vec<String>, fallback: &str| {
        if values.is_empty() && !fallback.is_empty() {
            vec![fallback.to_owned()]
        } else {
            values
        }
    };
    let request_observations = components(request_observations, &requested_semantic);
    let observations = components(observations, &actual_semantic);
    let shared_remix_name = (!conflicting_request_versions
        && !conflicting_candidate_versions
        && request_observations == observations)
        .then(|| {
            request_observations
                .iter()
                .find_map(|version| named_remix_credit(version, ' '))
        })
        .flatten();
    let release_caption = (!lexical_credit_override
        && primary_credit_override.is_none()
        && !conflicting_request_versions
        && !conflicting_candidate_versions)
        .then(|| {
            beatport_release::release_caption(
                track,
                candidate,
                meta,
                &request_observations,
                &observations,
            )
        })
        .flatten();
    let (observations, actual_semantic) = if release_caption.is_some() {
        actual_version = requested_semantic.clone();
        (request_observations.clone(), requested_semantic.clone())
    } else {
        (observations, actual_semantic)
    };
    let comparison_artist = &track.artist;
    let classical_caption_match = track.provider == "musicbrainz"
        && [
            Some(caption_title),
            meta["track"].as_str(),
            canonical_catalog,
        ]
        .into_iter()
        .flatten()
        .all(|observed| {
            crate::classical_movement_title::bwv_movement_titles_equivalent(&track.title, observed)
        });
    // A catalogue-numbered classical caption may differ only in composer
    // prefix, sub-number or movement-numeral format ("J.S. Bach: …, BWV
    // 846/1" against "…, BWV 846/1"). Different works, movements or version
    // text still compare by the ordinary title key below.
    // A "Composer: <exact Spotify movement title>" caption of a Spotify
    // numbered-movement request is verified only by its edition-bound
    // playback check (album and complete credits). The generic classical
    // title/credit rules below must not accept it when that check fails.
    let spotify_numbered_movement_claim = candidate.provider == "youtube"
        && crate::spotify_catalog_identity::numbered_movement_album_request(track).is_some_and(
            |(_, fingerprint)| {
                candidate.duration_seconds.is_some_and(|duration| {
                    crate::spotify_catalog_identity::numbered_movement_caption_matches(
                        &fingerprint,
                        &candidate.title,
                        duration,
                    )
                })
            },
        );
    // The uploader or artist rows may name the arranger of a requested
    // "(Arr. …)" annotation that the caption itself omits.
    let classical_observed_credits = filename_observations
        .is_none()
        .then(|| {
            candidate
                .uploader
                .iter()
                .map(String::as_str)
                .chain(meta["channel"].as_str())
                .chain(meta["artist"].as_str())
                .chain(
                    meta["artists"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str),
                )
                .map(|name| name.strip_suffix(" - Topic").unwrap_or(name).to_owned())
                .take(34)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let classical_declared_composers = declared_composer_names(track);
    let classical_requested_credits = structured_primary_credits(track, &track.artist)
        .into_iter()
        .chain(classical_declared_composers.iter().cloned())
        .collect::<Vec<_>>();
    // Every observed caption (display title, structured track/catalog title)
    // must agree: an unrelated leading phrase on the display title ("Wrong
    // performance J.S. Bach: …") keeps the ordinary comparison.
    let classical_catalogue_match = !classical_caption_match
        && !spotify_numbered_movement_claim
        && [
            Some(caption_title),
            Some(raw_candidate),
            meta["title"].as_str(),
        ]
        .into_iter()
        .flatten()
        .all(|observed| {
            crate::classical_movement_title::classical_titles_equivalent_with_composers(
                &track.title,
                observed,
                &classical_requested_credits,
                &classical_declared_composers,
                &classical_observed_credits,
            )
        });
    // A bare movement title against a label caption naming its parent work
    // and movement number (see `movement_subtitle_matches`).
    let classical_movement_subtitle_match = !classical_caption_match
        && !classical_catalogue_match
        && !spotify_numbered_movement_claim
        && filename_observations.is_none()
        && [
            Some(caption_title),
            Some(raw_candidate),
            meta["title"].as_str(),
        ]
        .into_iter()
        .flatten()
        .all(|observed| {
            crate::classical_movement_title::movement_subtitle_matches(
                &track.title,
                observed,
                &classical_observed_credits,
                &[
                    track.title.as_str(),
                    track.version.as_deref().unwrap_or_default(),
                    track.album.as_deref().unwrap_or_default(),
                ],
            )
        });
    let classical_caption_match =
        classical_caption_match || classical_catalogue_match || classical_movement_subtitle_match;
    let unresolved_annotation = !recording_scoped_title_alias
        && !classical_caption_match
        && prepared_unknown_annotation(
            candidate_evidence,
            &wanted_title,
            known_label,
            canonical_catalog,
        );
    let gloss_match = unresolved_annotation
        .then(|| {
            unresolved_candidate_gloss_matches_base_title(
                request_evidence,
                candidate_evidence,
                track,
                &request_title.title,
                &candidate_title,
                known_label,
            )
        })
        .unwrap_or_default();
    let unresolved_candidate_title_gloss = gloss_match.base_title_matches;
    let catalog_annotation_title_gloss = gloss_match.catalog_annotations_corroborated;
    let empty_title =
        title_key(&request_title.title).is_empty() || title_key(&candidate_title).is_empty();
    let title = if recording_scoped_title_alias || classical_caption_match {
        Comparison::Agree
    } else if empty_title || unresolved_annotation {
        Comparison::Unknown
    } else if title_key(&request_title.title) == title_key(&candidate_title)
        || caption_orientation.is_some()
            && crate::recording_identity::title_search_fold(&title_key(&request_title.title))
                == crate::recording_identity::title_search_fold(&title_key(&candidate_title))
    {
        Comparison::Agree
    } else {
        Comparison::Conflict
    };
    let identity_guests = RecordingIdentity::from_track(track)
        .credits
        .into_iter()
        .filter(|credit| crate::recording_identity::is_guest_performer_role(&credit.role))
        .map(|credit| credit.name)
        .collect::<Vec<_>>();
    let mut requested_guests = request_title
        .featured_credit
        .clone()
        .into_iter()
        .chain(identity_guests.iter().cloned())
        .chain(guest_from_title(&track.title))
        .collect::<Vec<_>>();
    let artist_array_observation = artist_array_observation(meta);
    if !artist_array_observation.uncertain {
        // A feature annotation can name several people in one string. Split
        // it only when independent structured artist rows corroborate every
        // component; preserve a matching atomic act name before splitting.
        requested_guests = requested_guests
            .iter()
            .flat_map(|guest| {
                if identity_guests
                    .iter()
                    .any(|declared| norm_artist(declared) == norm_artist(guest))
                {
                    vec![guest.clone()]
                } else {
                    expanded_credits(std::slice::from_ref(guest), &artist_array_observation.names)
                }
            })
            .collect();
    }
    requested_guests.sort();
    requested_guests.dedup();
    let mut request_primary_credits = primary_credit_override
        .filter(|credits| !credits.is_empty() && credits.len() <= 16)
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| structured_primary_credits(track, comparison_artist));
    // An artist join can also be part of an act's name. Require separate
    // source credits before splitting an unstructured request display name.
    if primary_credit_override.is_none()
        && request_identity.credits.is_empty()
        && !request_credit_source_uncertain
        && track.provenance["manualFields"]["artist"] != true
        && !artist_array_observation.uncertain
    {
        let observed_names = &artist_array_observation.names;
        if explicit_performer_credit_completeness(candidate, meta)
            && observed_names
                .iter()
                .any(|name| norm_artist(name) == norm_artist(comparison_artist))
        {
            request_primary_credits = vec![comparison_artist.clone()];
        } else {
            request_primary_credits = request_primary_credits
                .into_iter()
                .flat_map(|credit| {
                    split_corroborated_credits(&credit, observed_names)
                        .unwrap_or_else(|| vec![credit])
                })
                .collect();
        }
    }
    // A named remixer may also appear as a catalog artist. When both sides
    // name the same remix, its version already identifies that credit; the
    // caption need only identify the remaining performers.
    let source_bound_extractor_caption =
        matches!(
            meta["sourceMetadataOrigin"].as_str(),
            Some("ytDlpCandidateMetadata" | "ytDlpFullInfo")
        ) && matches!(candidate.provider.as_str(), "youtube" | "soundcloud")
            && candidate.id.split_once(':').is_some_and(|(provider, id)| {
                provider == candidate.provider
                    && !id.is_empty()
                    && meta["resolvedProviderId"].as_str() == Some(id)
            });
    let omitted_remixers = shared_remix_name
        .filter(|_| request_primary_credits.len() > 1)
        .and_then(|name| {
            // A provider can spell the same named edition as "DJ Name Vocal
            // Remix". Prefer an exact credit for the entirety of the name
            // before recognizing the explicit vocal qualifier.
            std::iter::once(name)
                .chain(name.strip_suffix(" vocal"))
                .find(|remixer| {
                    request_primary_credits
                        .iter()
                        .any(|name| norm_artist(name) == norm_artist(remixer))
                })
        })
        .filter(|remixer| {
            !artist_array_observation
                .names
                .iter()
                .any(|name| norm_artist(name) == norm_artist(remixer))
        })
        .map(|remixer| vec![norm_artist(remixer)])
        .or_else(|| {
            if shared_remix_name.is_none()
                || title != Comparison::Agree
                || !source_bound_extractor_caption
                || meta["sourceMetadataOrigin"] != "ytDlpFullInfo"
                || meta["provider"].as_str() != Some(candidate.provider.as_str())
                || filename_observations.is_some()
                || canonical_catalog.is_some()
                || meta["identityMetadataUncertain"] == true
                || artist_array_observation.declared
                || !field_artist_names(meta).is_empty()
                || lexical_credit_override
                || primary_credit_override.is_some()
                || request_credit_source_uncertain
                || !request_identity.credits.is_empty()
                || !valid_duration(track.duration_seconds)
                    .zip(valid_duration(candidate.duration_seconds))
                    .is_some_and(|(requested, actual)| (requested - actual).abs() <= 1.5)
            {
                return None;
            }
            captured_chart_composite_remixers(track, caption_title, &request_primary_credits)
        });
    if let Some(remixers) = &omitted_remixers {
        if request_primary_credits
            .iter()
            .any(|credit| !remixers.contains(&norm_artist(credit)))
        {
            request_primary_credits.retain(|credit| !remixers.contains(&norm_artist(credit)));
        }
    }
    let requested_performer_count = request_primary_credits
        .iter()
        .chain(requested_guests.iter())
        .map(|credit| norm_artist(credit))
        .filter(|credit| !credit.is_empty())
        .collect::<std::collections::HashSet<_>>()
        .len();
    let request_credit_parts = request_primary_credits
        .iter()
        .cloned()
        .chain(requested_guests.iter().cloned())
        .collect::<Vec<_>>();
    let comparison_credit_parts = request_credit_parts
        .iter()
        .map(|credit| {
            verified_credit_set_alias
                .and_then(|alias| {
                    alias
                        .requested_credits
                        .iter()
                        .zip(&alias.candidate_credits)
                        .find(|(requested, _)| norm_artist(requested) == norm_artist(credit))
                        .map(|(_, candidate)| candidate.clone())
                })
                .unwrap_or_else(|| credit.clone())
        })
        .collect::<Vec<_>>();
    let generated_remix_performers = if !meta["youtubeGeneratedArtistRoles"].is_null()
        && title == Comparison::Agree
        && !artist_array_observation.uncertain
        && !lexical_credit_override
        && primary_credit_override.is_none()
        && !request_credit_source_uncertain
        && requested_guests.is_empty()
        && valid_duration(track.duration_seconds)
            .zip(valid_duration(candidate.duration_seconds))
            .is_some_and(|(requested, actual)| (requested - actual).abs() <= 1.5)
    {
        shared_remix_name.and_then(|remixer| {
            crate::youtube_recording_metadata::generated_named_remix_performers(
                track,
                candidate,
                meta,
                &comparison_credit_parts,
                remixer,
            )
        })
    } else {
        None
    };
    let mut names = if let Some(release) = &release_caption {
        release.credits.clone()
    } else if let Some(performers) = &generated_remix_performers {
        performers.clone()
    } else if artist_array_observation.uncertain {
        Vec::new()
    } else if let Some(orientation) = &caption_orientation {
        expanded_credits(&[orientation.artist.clone()], &comparison_credit_parts)
    } else if filename_observations.is_some() {
        Vec::new()
    } else {
        let linked = field_artist_names(meta);
        crate::youtube_recording_metadata::generated_album_credits_for_request(
            track,
            candidate,
            meta,
            &request_credit_parts,
            &linked,
        )
        .unwrap_or(linked)
    };
    // Providers sometimes serialize absent credit arrays as JSON null or an
    // empty array. Both are no evidence and may fall back to an independent
    // exact caption prefix; malformed non-null structures remain blockers.
    let metadata_declares_artists = filename_observations.is_none()
        && (meta["identityMetadataUncertain"] == true || artist_array_observation.declared);
    // An agreeing ISRC may corroborate a single-edit spelling of a requested
    // credit in the caption ("NOTHANKYOU" for "NOTHANKYOUU"); see
    // `isrc_bound_accent_performer_match` for the guarded use.
    let identifiers_agree = !request_identity.identifier_conflict
        && request_identity
            .isrc
            .as_deref()
            .zip(meta["isrc"].as_str().and_then(normalize_isrc))
            .is_some_and(|(requested, observed)| requested == observed);
    let mut caption_names = if release_caption.is_some()
        || artist_array_observation.uncertain
        || caption_orientation.is_some()
    {
        Vec::new()
    } else {
        let caption = canonical_catalog.unwrap_or(caption_title);
        let mut observed = caption_artist_names(
            caption,
            comparison_artist,
            &requested_guests,
            Some(&comparison_credit_parts),
        );
        if observed.is_empty() && omitted_remixers.is_some() {
            observed = caption_artist_names(
                caption,
                &request_primary_credits.join(", "),
                &requested_guests,
                Some(&comparison_credit_parts),
            );
        }
        if observed.is_empty() && identifiers_agree {
            if let Some(respelled) =
                caption_single_edit_spellings(caption, &comparison_credit_parts)
            {
                observed = caption_artist_names(
                    caption,
                    comparison_artist,
                    &requested_guests,
                    Some(&respelled),
                );
            }
        }
        observed
    };
    let collaboration_caption = if !lexical_credit_override
        && filename_observations.is_none()
        && canonical_catalog.is_none()
        && !metadata_declares_artists
        && names.is_empty()
        && caption_orientation.is_none()
        && caption_names.len() <= 1
    {
        request_scoped_collaboration_caption(
            candidate,
            meta,
            &comparison_credit_parts,
            &wanted_title,
        )
    } else {
        Vec::new()
    };
    let collaboration_caption_coverage = !collaboration_caption.is_empty();
    if collaboration_caption_coverage {
        caption_names = collaboration_caption;
    }
    // A fresh yt-dlp YouTube or SoundCloud caption can close credits only when its
    // structured artist prefix and feature annotation parse to exactly the
    // requested performer set. Public search display strings, stale catalog
    // rows, and captions with contradictory structured artist metadata remain
    // open-world evidence. Lexical-only aliases can resolve names for this
    // request but do not authorize either caption-derived completeness path.
    let fresh_caption_credits_complete = !lexical_credit_override
        && filename_observations.is_none()
        && meta["identityMetadataUncertain"] != true
        && canonical_catalog.is_none()
        && !caption_names.is_empty()
        && source_bound_extractor_caption
        && (!metadata_declares_artists || {
            let parsed_structured = expanded_credits(&names, &comparison_credit_parts)
                .iter()
                .map(|name| norm_artist(name))
                .collect::<std::collections::HashSet<_>>();
            !parsed_structured.is_empty()
                && parsed_structured.iter().all(|name| {
                    caption_names
                        .iter()
                        .any(|credit| norm_artist(credit) == *name)
                })
        });
    // A bound catalog row can also corroborate a full caption when both the
    // structured artist rows and the explicitly parsed caption name exactly
    // the same requested set. A flat array alone still cannot close credits.
    let bound_caption_credits_complete = !lexical_credit_override
        && canonical_catalog.is_some()
        && meta["identityMetadataUncertain"] != true
        && !names.is_empty()
        && !caption_names.is_empty()
        && {
            let mut structured = expanded_credits(&names, &comparison_credit_parts)
                .iter()
                .map(|name| norm_artist(name))
                .collect::<Vec<_>>();
            let mut caption = expanded_credits(&caption_names, &comparison_credit_parts)
                .iter()
                .map(|name| norm_artist(name))
                .collect::<Vec<_>>();
            structured.sort();
            structured.dedup();
            caption.sort();
            caption.dedup();
            structured == caption
        };
    if !artist_array_observation.uncertain {
        if let Some((_, credits)) = &title_first_caption {
            caption_names.extend(credits.iter().cloned());
        }
    }
    if let Some(folder_artist) = filename_observations
        .as_ref()
        .and_then(|observations| observations.folder_artist.as_ref())
    {
        caption_names.push(folder_artist.clone());
    }
    if names.is_empty() && !metadata_declares_artists {
        names = std::mem::take(&mut caption_names);
    } else if canonical_catalog.is_none() && !caption_names.is_empty() {
        // Caption corroborates a composite provider field only when it carries
        // the complete requested credit list, including any named guest.
        names.extend(caption_names);
    }
    // An agreeing ISRC lets a composite caption credit split around a
    // single-edit spelling of a requested credit ("…, NOTHANKYOU" for
    // "NOTHANKYOUU"); the spelling itself is judged by the ISRC-bound
    // performer rule below.
    names = if identifiers_agree {
        expanded_credits_with_spelling_variants(&names, &comparison_credit_parts)
    } else {
        expanded_credits(&names, &comparison_credit_parts)
    };
    // YouTube's auto-generated "<Artist> - Topic" channels name the release
    // artist. When that name is one of the requested credits it is positive
    // performer evidence (it never introduces an unrequested name) for
    // Strict and Flexible. A channel name is never Exact credit proof.
    let mut topic_channel_credit: Option<String> = None;
    if filename_observations.is_none()
        && !spotify_numbered_movement_claim
        && candidate.provider == "youtube"
        && meta["identityMetadataUncertain"] != true
        && !artist_array_observation.uncertain
    {
        let topic_artist = candidate
            .uploader
            .as_deref()
            .or_else(|| meta["channel"].as_str())
            .and_then(|channel| channel.trim().strip_suffix(" - Topic"))
            .map(str::trim)
            .filter(|name| !name.is_empty());
        if let Some(requested) = topic_artist.and_then(|topic| {
            request_credit_parts
                .iter()
                .find(|credit| norm_artist(credit) == norm_artist(topic))
        }) {
            let key = norm_artist(requested);
            if !names.iter().any(|name| norm_artist(name) == key) {
                topic_channel_credit = Some(key);
            }
            names.push(requested.clone());
        }
    }
    let mut seen_credit_keys = std::collections::HashSet::new();
    names.retain(|name| seen_credit_keys.insert(norm_artist(name)));
    let actual_guests = if lexical_credit_override {
        caption_features_for_requested_title(raw_candidate, &track.title, &comparison_credit_parts)
    } else {
        guest_from_title(raw_candidate)
    };
    let actual_guests = if artist_array_observation.uncertain {
        actual_guests
    } else {
        expanded_credits(&actual_guests, &artist_array_observation.names)
    };
    let mut guests = features_match(&requested_guests, &actual_guests);
    if lexical_credit_override && requested_guests.is_empty() && !actual_guests.is_empty() {
        let known_lexical_credits = comparison_credit_parts
            .iter()
            .map(|credit| norm_artist(credit))
            .filter(|credit| !credit.is_empty())
            .collect::<std::collections::HashSet<_>>();
        let mut observed_lexical_guests =
            expanded_credits(&actual_guests, &comparison_credit_parts)
                .into_iter()
                .map(|credit| norm_artist(&credit))
                .filter(|credit| !credit.is_empty())
                .collect::<Vec<_>>();
        observed_lexical_guests.sort();
        observed_lexical_guests.dedup();
        guests = if observed_lexical_guests
            .iter()
            .all(|guest| known_lexical_credits.contains(guest))
        {
            Comparison::Agree
        } else {
            Comparison::Conflict
        };
    }
    if !requested_guests.is_empty() && guests == Comparison::Unknown && !names.is_empty() {
        let all_known = requested_guests.iter().all(|guest| {
            names
                .iter()
                .any(|name| norm_artist(name) == norm_artist(guest))
        });
        if all_known {
            guests = Comparison::Agree;
        }
    }
    if !requested_guests.is_empty() && guests == Comparison::Unknown && !names.is_empty() {
        let main = request_primary_credits
            .iter()
            .map(|name| norm_artist(name))
            .collect::<Vec<_>>();
        let extras = names
            .iter()
            .filter(|name| !main.contains(&norm_artist(name)))
            .cloned()
            .collect::<Vec<_>>();
        if !extras.is_empty() {
            guests = features_match(&requested_guests, &extras);
        }
    }
    // Extra structured credits are permitted if they do not contradict a named guest.
    if requested_guests.is_empty() && !(lexical_credit_override && !actual_guests.is_empty()) {
        guests = Comparison::Unknown;
    }
    let exact_recording_bound = verified_recording_binding(track, candidate, meta);
    let verified_musicbrainz_credits_complete = filename_observations.is_none()
        && verified_musicbrainz_performer_credits_complete(track, candidate, meta);
    let structured_credits_complete = filename_observations.is_none()
        && (explicit_performer_credit_completeness(candidate, meta)
            || verified_musicbrainz_credits_complete);
    // Flat artist arrays and generic captions stay open-world. The narrowly
    // validated full-caption case above is an explicit structure witness.
    let credits_complete = structured_credits_complete
        || release_caption
            .as_ref()
            .is_some_and(|release| release.fresh)
        || fresh_caption_credits_complete
        || bound_caption_credits_complete;
    let request_credits_complete = (request_identity.credits_complete
        && track.provenance["manualFields"]["artist"] != true)
        || track.provenance["performerCreditsComplete"] == true
            && track.provenance["manualFields"]["performerCreditsComplete"] == true
        || track.provenance["manualFields"]["artist"] == true && request_primary_credits.len() > 1;
    // Classical providers credit the composer beside the performers
    // ("Johann Sebastian Bach, Yo-Yo Ma"). When the title's catalogue number
    // implies that composer, compare only the performers. A composer-only
    // request keeps the ordinary (conservative) comparison.
    let catalogue_composer_split = if spotify_numbered_movement_claim {
        None
    } else {
        crate::classical_movement_title::split_classical_composer_credits(
            &track.title,
            raw_candidate,
            &request_primary_credits,
            &names,
            &declared_composer_names(track),
        )
    };
    let (artist_match_primary, artist_match_names): (&[String], &[String]) =
        match &catalogue_composer_split {
            Some((requested, observed)) => (requested.as_slice(), observed.as_slice()),
            None => (request_primary_credits.as_slice(), names.as_slice()),
        };
    // Exact compares only credit observations, never the Topic channel name.
    let exact_artist_match_names = artist_match_names
        .iter()
        .filter(|name| topic_channel_credit.as_deref() != Some(norm_artist(name).as_str()))
        .cloned()
        .collect::<Vec<_>>();
    let artist_comparison = |level, flexible_guests| {
        let artist_guests = if flexible_guests && guests == Comparison::Unknown {
            &[][..]
        } else {
            &requested_guests[..]
        };
        let artist_match_names = if level == MatchLevel::Exact {
            exact_artist_match_names.as_slice()
        } else {
            artist_match_names
        };
        if names.is_empty() && exact_recording_bound {
            Comparison::Agree
        } else {
            artist_match(
                comparison_artist,
                artist_match_primary,
                artist_match_names,
                artist_guests,
                level,
                credits_complete,
                request_credits_complete,
                exact_recording_bound,
                verified_name_alias,
                verified_credit_set_alias,
            )
        }
    };
    let mut artists = artist_comparison(MatchLevel::Balanced, false);
    let mut artists_flexible = artist_comparison(MatchLevel::Flexible, true);
    // Compare the performer evidence that is actually present even when it
    // is not exhaustive. Closed-world completeness controls whether extra or
    // missing credits can prove a conflict; it must not erase a known wrong
    // performer (or an exact coverage match) from the comparison itself.
    let mut artists_exact = artist_comparison(MatchLevel::Exact, false);
    let actual_kind = version_kind(&actual_version);
    let requested_kind = version_kind(&requested_semantic);
    // A distributor-delivered ("Provided to YouTube") release whose own track
    // title equals the request's full title, annotation included, and carries a
    // dated performance ("... / Live at Walt Disney Concert Hall / 2019"), is
    // that exact recording: a different performance has a different venue or
    // date in its title. The fresh, ID-bound extraction, agreeing artists and a
    // runtime within 2 s are required, and nothing may conflict.
    let generated_title_version_proof = candidate.provider == "youtube"
        && meta["provider"] == "youtube"
        && meta["sourceMetadataOrigin"] == "ytDlpFullInfo"
        && meta["identityMetadataUncertain"] != true
        && !artist_array_observation.uncertain
        && candidate
            .id
            .strip_prefix("youtube:")
            .is_some_and(|id| meta["resolvedProviderId"].as_str() == Some(id))
        && meta["youtubeGeneratedDistributor"]
            .as_str()
            .is_some_and(|distributor| !distributor.trim().is_empty())
        && !requested_semantic.is_empty()
        && !conflicting_request_versions
        && !conflicting_candidate_versions
        && title == Comparison::Agree
        && artists == Comparison::Agree
        && requested_guests.is_empty()
        && track.provenance["manualFields"]["artist"] != true
        && {
            let full = norm(&track.title);
            !full.is_empty()
                && meta["track"].as_str().map(norm).as_deref() == Some(full.as_str())
                && track.title.contains(['(', '['])
                && full.split_whitespace().any(|word| {
                    word.len() == 4
                        && (word.starts_with("19") || word.starts_with("20"))
                        && word.bytes().all(|byte| byte.is_ascii_digit())
                })
        }
        && valid_duration(track.duration_seconds)
            .zip(valid_duration(
                meta["duration"].as_f64().or(candidate.duration_seconds),
            ))
            .is_some_and(|(a, b)| (a - b).abs() <= 2.0);
    let version = if conflicting_request_versions || conflicting_candidate_versions {
        Comparison::Conflict
    } else if generated_title_version_proof {
        Comparison::Agree
    } else if requested_semantic.is_empty() && actual_semantic.is_empty() {
        Comparison::Unknown
    } else if request_observations == observations {
        Comparison::Agree
    } else if actual_semantic.is_empty() {
        Comparison::Unknown
    } else {
        Comparison::Conflict
    };
    let target_runtime = valid_duration(track.duration_seconds);
    let candidate_runtime =
        valid_duration(meta["duration"].as_f64().or(candidate.duration_seconds));
    let runtime = match (target_runtime, candidate_runtime) {
        (Some(a), Some(b)) if close(a, b) => Comparison::Agree,
        (Some(_), Some(_)) => Comparison::Conflict,
        _ => Comparison::Unknown,
    };
    let authoritative = catalog_metadata_bound(candidate, meta);
    let topic_full = topic_metadata_complete(track, candidate, meta);
    let preview_too_short = candidate_runtime.is_some_and(|d| d <= 30.0)
        && target_runtime.is_none_or(|d| d > 30.0)
        || meta["isPreview"].as_bool() == Some(true) && target_runtime.is_none_or(|d| d > 30.0);
    let target_isrc = request_identity.isrc.clone();
    let candidate_isrc = meta["isrc"].as_str().and_then(normalize_isrc);
    let isrc = if request_identity.identifier_conflict {
        Comparison::Conflict
    } else {
        match (target_isrc, candidate_isrc) {
            (Some(a), Some(b)) if a == b => Comparison::Agree,
            (Some(_), Some(_)) => Comparison::Conflict,
            _ => Comparison::Unknown,
        }
    };
    // Accent folding is normally search-only. Permit it as comparison-only
    // performer coverage when exact title, runtime, and ISRC independently
    // bind the candidate to this recording. This does not change canonical
    // names, aliases, or Exact-mode decisions, and it cannot override a
    // closed-world request's additional-credit conflict or edition mismatch.
    let isrc_bound_accent_performer_match = title == Comparison::Agree
        && runtime == Comparison::Agree
        && isrc == Comparison::Agree
        && version != Comparison::Conflict
        && !request_credits_complete
        // An agreeing ISRC corroborates an accent-folded or single-edit
        // spelling of the same credited act; it never applies to Exact.
        && spelling_variant_covers_requested_credits(&request_credit_parts, &names, true);
    // A title-first caption can establish the performer spelling when its
    // right-hand credit and independent uploader both match the request. Keep
    // the accent-fold allowance request-scoped and require title, runtime, and
    // edition agreement before it affects any matching level.
    // The uploader display name only orients the caption; the accent-folded
    // credit allowance additionally needs the artist's channel signal (an
    // auto-generated Topic channel or a verified badge), and never applies
    // to Exact.
    let request_corroborated_caption_spelling = caption_orientation.is_some()
        && title == Comparison::Agree
        && runtime == Comparison::Agree
        && version != Comparison::Conflict
        && !request_credits_complete
        && search_folded_covers_requested_credits(&request_credit_parts, &names);
    let request_corroborated_caption_artist_match =
        request_corroborated_caption_spelling && artist_channel_signal(candidate, meta);
    // Flat search rows carry no verified-channel badge: keep such a row
    // inspectable (artists unknown, not agreed) so extraction can supply it.
    let request_corroborated_caption_search_hint = request_corroborated_caption_spelling
        && !request_corroborated_caption_artist_match
        && meta["sourceMetadataOrigin"] == "ytDlpCandidateMetadata";
    let collaboration_caption_artist_match = collaboration_caption_coverage
        && title == Comparison::Agree
        && runtime == Comparison::Agree
        && version != Comparison::Conflict
        && !conflicting_candidate_versions
        && !conflicting_request_versions
        && isrc != Comparison::Conflict
        && requested_guests.is_empty()
        && search_folded_covers_requested_credits(&comparison_credit_parts, &names);
    // Fresh structured credits on the verified primary artist's channel can
    // corroborate spelling variants without turning the channel into a guest
    // credit. Preserve Exact policy and closed-world credit requirements.
    let verified_channel_accent_match = candidate.provider == "youtube"
        && meta["provider"] == "youtube"
        && meta["channelIsVerified"] == true
        && meta["sourceMetadataOrigin"] == "ytDlpFullInfo"
        && meta["identityMetadataUncertain"] != true
        && !artist_array_observation.uncertain
        && artist_array_observation.declared
        && candidate
            .id
            .strip_prefix("youtube:")
            .is_some_and(|id| !id.is_empty() && meta["resolvedProviderId"].as_str() == Some(id))
        && request_primary_credits.first().is_some_and(|primary| {
            names
                .iter()
                .any(|name| norm_artist(name) == norm_artist(primary))
                && meta["channel"]
                    .as_str()
                    .is_some_and(|channel| uploader_matches_request_artist(channel, primary))
        })
        && title == Comparison::Agree
        && runtime == Comparison::Agree
        && version != Comparison::Conflict
        && isrc != Comparison::Conflict
        && !request_credits_complete
        && requested_guests.is_empty()
        && accent_folded_covers_requested_credits(&request_credit_parts, &names);
    // An exact album row independently binds the title, timing and linked
    // artist. Use spelling equivalence for retrieval, then require the fresh
    // extractor to corroborate the same linked credits before playback.
    let verified_album_credits = meta["sourceMetadataOrigin"] == "ytDlpFullInfo"
        && meta["artistCreditSource"] == "youtubeMusicCatalogVerifiedAlbum"
        && meta["channelIsVerified"] == true
        && candidate
            .id
            .strip_prefix("youtube:")
            .is_some_and(|id| meta["resolvedProviderId"].as_str() == Some(id));
    let album_accent_match = title == Comparison::Agree
        && runtime == Comparison::Agree
        && version != Comparison::Conflict
        && isrc != Comparison::Conflict
        && meta["identityMetadataUncertain"] != true
        && !artist_array_observation.uncertain
        && !request_credit_source_uncertain
        && track.provenance["manualFields"]["artist"] != true
        && requested_guests.is_empty()
        && (meta["sourceMetadataOrigin"].is_null() || verified_album_credits)
        && accent_folded_covers_requested_credits(&request_credit_parts, &names)
        && crate::youtube_recording_metadata::preferred_album_locator(track, candidate);
    let extractor_bound = matches!(candidate.provider.as_str(), "youtube" | "soundcloud")
        && matches!(
            meta["sourceMetadataOrigin"].as_str(),
            Some("ytDlpCandidateMetadata" | "ytDlpFullInfo")
        )
        && candidate.id.split_once(':').is_some_and(|(provider, id)| {
            provider == candidate.provider
                && !id.is_empty()
                && meta["resolvedProviderId"].as_str() == Some(id)
        })
        && meta["identityMetadataUncertain"] != true;
    // A source-bound structured collaboration can corroborate an accent
    // spelling when every credit maps uniquely and another credit is exact.
    let corroborated_performers = generated_remix_performers
        .as_deref()
        .unwrap_or(&artist_array_observation.names);
    // Deliberately provider-specific: Traxsource renders artist links
    // without diacritics, so an accent-only difference against an extractor
    // credit list is a known rendering loss there. Other catalogs keep
    // canonical spellings, and for them an accent-only difference still
    // needs a verified channel, album or ISRC (see the rules above);
    // generalising this would accept unverified YouTube credit lists.
    let catalog_collaboration_accent_match = track.provider == "traxsource"
        && track.provenance["manualFields"]["artist"] != true
        && track.provenance["manualFields"]["artistCredits"] != true
        && !request_credit_source_uncertain
        && extractor_bound
        && !artist_array_observation.uncertain
        && request_credit_parts.len() >= 2
        && corroborated_performers.len() == request_credit_parts.len()
        && title == Comparison::Agree
        && target_runtime
            .zip(candidate_runtime)
            .is_some_and(|(a, b)| (a - b).abs() <= 2.0)
        && version != Comparison::Conflict
        && isrc != Comparison::Conflict
        && requested_guests.is_empty()
        && actual_guests.is_empty()
        && request_credit_parts.iter().any(|credit| {
            corroborated_performers
                .iter()
                .any(|name| norm_artist(name) == norm_artist(credit))
        })
        && accent_folded_covers_requested_credits(&request_credit_parts, corroborated_performers);
    // Keyed on the data shape, not the provider: a catalog version that is
    // only a printed runtime ("(5:28)", as DJ stores print it) names the
    // extended mix when that runtime equals the request and the candidate.
    let runtime_only_extended_label = track.provenance["manualFields"]["version"] != true
        && request_observations.is_empty()
        && observations == ["extended mix"]
        && printed_runtime
            .zip(target_runtime)
            .is_some_and(|(printed, runtime)| (printed - runtime).abs() <= 1.0)
        && target_runtime
            .zip(candidate_runtime)
            .is_some_and(|(a, b)| (a - b).abs() <= 2.0)
        && (extractor_bound || authoritative);
    let accent_folded_performer_match = isrc_bound_accent_performer_match
        || verified_channel_accent_match
        || album_accent_match
        || catalog_collaboration_accent_match
        || collaboration_caption_artist_match
            && accent_folded_covers_requested_credits(&comparison_credit_parts, &names);
    if accent_folded_performer_match {
        artists = Comparison::Agree;
        artists_flexible = Comparison::Agree;
    }
    if catalog_collaboration_accent_match && (exact_recording_bound || isrc == Comparison::Agree) {
        artists_exact = Comparison::Agree;
    }
    if collaboration_caption_artist_match {
        artists = Comparison::Agree;
        artists_flexible = Comparison::Agree;
    }
    if request_corroborated_caption_artist_match {
        artists = Comparison::Agree;
        artists_flexible = Comparison::Agree;
    }
    if request_corroborated_caption_search_hint {
        for comparison in [&mut artists, &mut artists_flexible, &mut artists_exact] {
            if *comparison == Comparison::Conflict {
                *comparison = Comparison::Unknown;
            }
        }
    }
    // A person credited by family name only on an official release ("HAUSER"
    // for "Stjepan Hauser"). A flat search row can only be kept inspectable
    // (never accepted); the fresh extractor must then show a distributor-
    // generated recording of the requested album, with matching runtime.
    let stage_family = stage_name_family_key(&request_credit_parts);
    let stage_name_search_hint = stage_family.as_deref().is_some_and(|family| {
        candidate.provider == "youtube"
            && meta["sourceMetadataOrigin"] == "ytDlpCandidateMetadata"
            && [
                candidate.uploader.as_deref(),
                meta["uploader"].as_str(),
                meta["channel"].as_str(),
                meta["artist"].as_str(),
            ]
            .into_iter()
            .flatten()
            .any(|channel| stage_name_credit_key(channel) == family)
            && title == Comparison::Agree
            && runtime == Comparison::Agree
            && version != Comparison::Conflict
            && isrc != Comparison::Conflict
            && requested_guests.is_empty()
            && track.provenance["manualFields"]["artist"] != true
    });
    let stage_name_credit_match = stage_family.as_deref().is_some_and(|family| {
        candidate.provider == "youtube"
            && meta["provider"] == "youtube"
            && meta["sourceMetadataOrigin"] == "ytDlpFullInfo"
            && meta["identityMetadataUncertain"] != true
            && !artist_array_observation.uncertain
            && artist_array_observation.declared
            && candidate
                .id
                .strip_prefix("youtube:")
                .is_some_and(|id| meta["resolvedProviderId"].as_str() == Some(id))
            && meta["youtubeGeneratedDistributor"]
                .as_str()
                .is_some_and(|distributor| !distributor.trim().is_empty())
            && track
                .album
                .as_deref()
                .map(norm)
                .filter(|album| !album.is_empty())
                .zip(meta["youtubeGeneratedAlbum"].as_str().map(norm))
                .is_some_and(|(requested, observed)| requested == observed)
            && title == Comparison::Agree
            && target_runtime
                .zip(candidate_runtime)
                .is_some_and(|(a, b)| (a - b).abs() <= 2.0)
            && version != Comparison::Conflict
            && isrc != Comparison::Conflict
            && requested_guests.is_empty()
            && track.provenance["manualFields"]["artist"] != true
            && names
                .iter()
                .filter(|name| stage_name_credit_key(name) == family)
                .count()
                == 1
            // Another person sharing the family name is a different artist.
            && !names.iter().any(|name| {
                let key = stage_name_credit_key(name);
                key != family && key.split_whitespace().last() == Some(family)
            })
    });
    // Official-release performer-set rule. A multi-credit request (classical
    // catalogs list composer, soloist, orchestra and conductor together) is a
    // set: an auto-generated Topic or distributor-delivered upload credited to
    // a subset of those names, on the identical album with the same title and
    // runtime, is that release. Another recording by a credited orchestra sits
    // on another album and does not qualify.
    let official_release_performer_set = candidate.provider == "youtube"
        && meta["provider"] == "youtube"
        && meta["sourceMetadataOrigin"] == "ytDlpFullInfo"
        && meta["identityMetadataUncertain"] != true
        && !artist_array_observation.uncertain
        && !request_credit_source_uncertain
        && candidate
            .id
            .strip_prefix("youtube:")
            .is_some_and(|id| meta["resolvedProviderId"].as_str() == Some(id))
        // Only an auto-generated Topic channel qualifies: its stem is one
        // credited performer. A distributor description lists every credit, so
        // a request with an extra credit stays unmatched there.
        && [candidate.uploader.as_deref(), meta["channel"].as_str()]
            .into_iter()
            .flatten()
            .filter_map(|channel| channel.trim().strip_suffix(" - Topic"))
            .any(|stem| {
                request_credit_parts
                    .iter()
                    .any(|credit| norm_artist(credit) == norm_artist(stem))
            })
        && request_credit_parts.len() >= 2
        && !names.is_empty()
        && names.iter().all(|name| {
            request_credit_parts
                .iter()
                .any(|credit| norm_artist(credit) == norm_artist(name))
        })
        && track
            .album
            .as_deref()
            .map(norm)
            .filter(|album| !album.is_empty())
            .zip(
                [
                    meta["youtubeGeneratedAlbum"].as_str(),
                    // The extractor's Topic projection keeps the description-
                    // corroborated release under `topicAlbum`, not `album`.
                    meta["topicAlbum"].as_str(),
                    meta["album"].as_str(),
                ]
                .into_iter()
                .flatten()
                .map(norm)
                .find(|album| !album.is_empty()),
            )
            .is_some_and(|(requested, observed)| requested == observed)
        && title == Comparison::Agree
        && target_runtime
            .zip(candidate_runtime)
            .is_some_and(|(a, b)| (a - b).abs() <= 2.0)
        && version != Comparison::Conflict
        && isrc != Comparison::Conflict
        && requested_guests.is_empty()
        && track.provenance["manualFields"]["artist"] != true;
    if official_release_performer_set {
        artists = Comparison::Agree;
        artists_flexible = Comparison::Agree;
    }
    if stage_name_credit_match {
        artists = Comparison::Agree;
        artists_flexible = Comparison::Agree;
    }
    if stage_name_search_hint {
        for comparison in [&mut artists, &mut artists_flexible, &mut artists_exact] {
            if *comparison == Comparison::Conflict {
                *comparison = Comparison::Unknown;
            }
        }
    }
    // Flexible only: on the evidenced same release with agreeing title and
    // runtime, a candidate that credits every requested performer plus others
    // (an accompanist or arranger the request omitted) is a superset, not a
    // different artist. Any missing requested performer still conflicts.
    let same_release = fresh_same_release_evidence(track, candidate);
    if same_release
        && artists_flexible == Comparison::Conflict
        && title == Comparison::Agree
        && runtime == Comparison::Agree
        && artist_match(
            comparison_artist,
            artist_match_primary,
            artist_match_names,
            if guests == Comparison::Unknown {
                &[][..]
            } else {
                &requested_guests[..]
            },
            MatchLevel::Flexible,
            credits_complete,
            false,
            exact_recording_bound,
            verified_name_alias,
            verified_credit_set_alias,
        ) == Comparison::Agree
    {
        artists_flexible = Comparison::Agree;
    }
    let work_ids = [meta["workId"].as_str(), meta["work_id"].as_str()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    let linked = !work_ids.is_empty()
        && (request_identity
            .work_ids
            .iter()
            .any(|x| work_ids.contains(&x.as_str()))
            || track.provenance["workIds"].as_array().is_some_and(|xs| {
                xs.iter()
                    .filter_map(Value::as_str)
                    .any(|x| work_ids.contains(&x))
            }));
    let proven_same_recording =
        exact_recording_bound || (authoritative && isrc == Comparison::Agree);
    let work = if !proven_same_recording
        && conflicting_soundtrack_works(request_evidence, candidate_evidence)
    {
        Comparison::Conflict
    } else if linked {
        Comparison::Agree
    } else {
        Comparison::Unknown
    };
    let explicit_alt = matches!(actual_kind.as_str(), "live" | "remix" | "cover");
    // The matcher has no Settings/selected argument. Mirror the explicit
    // pinned-source markers here, then require the exact provider ID so an
    // automatic browser import cannot bypass this identity check.
    let source_locked_to_this_youtube_video = candidate.provider == "youtube"
        && track.provider == "youtube"
        && (track.provenance["explicitSourceLock"] == true
            || track.provenance["userSelectedSource"] == true
            || (track.provenance["playbackMode"].as_str() == Some("source")
                && !(track.provenance["browserImport"] == true
                    && track.provenance["captureProvider"].as_str() == Some("youtube")
                    && track.provenance["manualFields"]["playbackMode"] != true)))
        && candidate.id.strip_prefix("youtube:") == Some(track.provider_id.as_str());
    // Explicit yt-dlp metadata says this video is an album, not an individual
    // recording. Missing request duration must not turn that into a track
    // match. Preserve a long-form request and its exact manually locked video.
    let full_album_content = meta["isFullAlbum"] == true
        && candidate.provider == "youtube"
        && meta["provider"].as_str() == Some("youtube")
        && candidate
            .id
            .strip_prefix("youtube:")
            .is_some_and(|id| meta["resolvedProviderId"].as_str() == Some(id))
        && matches!(
            meta["sourceMetadataOrigin"].as_str(),
            Some("ytDlpCandidateMetadata" | "ytDlpFullInfo")
        )
        && !track.title.to_ascii_lowercase().contains("full album")
        && !track
            .version
            .as_deref()
            .is_some_and(|version| version.to_ascii_lowercase().contains("full album"))
        && !source_locked_to_this_youtube_video;
    let cover_evidence = actual_kind == "cover"
        && (linked || explicit_original_cover(&candidate.title, &track.artist, &names));
    let dimensions = MatchDimensions {
        title,
        artists,
        guests,
        version,
        runtime,
        isrc,
        work,
    };
    let catalog_id_conflict = candidate.provider == "monochrome"
        && meta["provider"].as_str() == Some("monochrome")
        && meta["trackId"]
            .as_str()
            .is_some_and(|id| !id.is_empty() && candidate.id != format!("monochrome:{id}"));
    let proof_strength = if !request_identity.identifier_conflict
        && !catalog_id_conflict
        && (exact_recording_bound || isrc == Comparison::Agree)
    {
        ProofStrength::RecordingIdentifier
    } else {
        ProofStrength::MetadataOnly
    };
    let mut expected = request_credit_parts
        .iter()
        .map(|s| norm_artist(s))
        .collect::<Vec<_>>();
    let mut actual = names.iter().map(|s| norm_artist(s)).collect::<Vec<_>>();
    if request_corroborated_caption_artist_match
        || verified_channel_accent_match
        || album_accent_match
        || catalog_collaboration_accent_match
    {
        // Preserve provider spelling in `names` and evidence, but compare the
        // single uploader-and-caption-verified accent variant as the request
        // credit. This closes missing/extra bookkeeping only for the same
        // request-scoped path that already passed title, runtime, version,
        // source-ID and uploader checks above.
        for requested in &expected {
            let folded = crate::recording_identity::artist_search_fold(requested);
            let matches = actual
                .iter()
                .enumerate()
                .filter(|(_, candidate)| {
                    crate::recording_identity::artist_search_fold(candidate) == folded
                })
                .map(|(index, _)| index)
                .collect::<Vec<_>>();
            if matches.len() == 1 {
                actual[matches[0]] = requested.clone();
            }
        }
    }
    let mut credit_aliases = verified_name_alias
        .map(|(requested, candidate)| vec![(norm_artist(requested), norm_artist(candidate))])
        .unwrap_or_default();
    if let Some(alias) = verified_credit_set_alias {
        credit_aliases.extend(
            alias
                .requested_credits
                .iter()
                .zip(&alias.candidate_credits)
                .map(|(requested, candidate)| (norm_artist(requested), norm_artist(candidate))),
        );
    }
    for credit in &mut expected {
        if actual.contains(credit) {
            continue;
        }
        if let Some((_, candidate)) = credit_aliases
            .iter()
            .find(|(requested, candidate)| requested == credit && actual.contains(candidate))
        {
            *credit = candidate.clone();
        }
    }
    let missing_performers = expected
        .iter()
        .filter(|key| !key.is_empty() && !actual.contains(key))
        .cloned()
        .collect();
    let extra_performers = actual
        .iter()
        .filter(|key| !key.is_empty() && !expected.contains(key))
        .cloned()
        .collect();
    let empty_artist = norm_artist(&track.artist).is_empty()
        || names.iter().any(|name| norm_artist(name).is_empty());
    let unverified_credit_hint = unverified_by_credit_hint(raw_candidate).is_some()
        || unverified_by_credit_hint(&candidate.title).is_some();
    let captured_distributor_collaboration = !artist_array_observation.uncertain
        && !request_credit_source_uncertain
        && requested_guests.is_empty()
        && actual_guests.is_empty()
        && captured_collaboration_matches_distributor(
            track,
            candidate,
            meta,
            captured_edition,
            &artist_array_observation.names,
        );
    let mut incomplete_parsing_sources = Vec::new();
    for text in &request_evidence.texts {
        if text.parsed.parsing_incomplete {
            let source = format!("request:{}", text.origin.field);
            if !incomplete_parsing_sources.contains(&source) {
                incomplete_parsing_sources.push(source);
            }
        }
    }
    if request_credit_source_uncertain {
        let source = "request:provenance.artistCredits".to_owned();
        if !incomplete_parsing_sources.contains(&source) {
            incomplete_parsing_sources.push(source);
        }
    }
    for text in &candidate_evidence.texts {
        if text.parsed.parsing_incomplete {
            let source = format!("candidate:{}", text.origin.field);
            if !incomplete_parsing_sources.contains(&source) {
                incomplete_parsing_sources.push(source);
            }
        }
    }
    for (field, label) in [
        ("artist", "candidate:sourceMetadata.artist"),
        (
            "descriptionCreditLine",
            "candidate:sourceMetadata.descriptionCreditLine",
        ),
    ] {
        if meta[field]
            .as_str()
            .is_some_and(|text| parse_recording_text(text).parsing_incomplete)
        {
            let source = label.to_owned();
            if !incomplete_parsing_sources.contains(&source) {
                incomplete_parsing_sources.push(source);
            }
        }
    }
    if meta["identityMetadataUncertain"] == true {
        let source = "candidate:sourceMetadata.identityMetadata".to_owned();
        if !incomplete_parsing_sources.contains(&source) {
            incomplete_parsing_sources.push(source);
        }
    }
    let structured_candidate_credits = {
        let mut base = field_artist_names(meta);
        if base.is_empty() {
            if let Some(items) = meta["youtubeGeneratedArtistCredits"].as_array() {
                base = items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
                    .collect();
            }
        }
        expanded_credits(&base, &comparison_credit_parts)
    };
    let structured_candidate_keys = structured_candidate_credits
        .iter()
        .map(|name| norm_artist(name))
        .filter(|key| !key.is_empty())
        .collect::<std::collections::HashSet<_>>();
    let topic_credit_superset_official = official_youtube_credit_superset_source(
        candidate,
        meta,
        topic_full,
        &request_primary_credits,
    );
    let topic_credit_superset_credits_covered = !structured_candidate_keys.is_empty()
        && !expected.is_empty()
        && expected
            .iter()
            .all(|credit| structured_candidate_keys.contains(credit));
    let candidate_version_is_plain = candidate_version_is_plain(
        candidate,
        meta,
        &actual_version,
        &actual_kind,
        &observations,
        conflicting_candidate_versions,
    );
    ComparisonFacts {
        dimensions,
        uncorroborated_title_first_caption: provider_caption
            .as_ref()
            .is_some_and(|caption| !caption.corroborated),
        longer_roster_caption: provider_caption
            .as_ref()
            .is_some_and(|caption| caption.description_roster_and_longer),
        longer_roster_lead: runs_longer(track, candidate.duration_seconds)
            && youtube_title_performer_inspection_hint(track, candidate),
        topic_credit_superset_official,
        topic_credit_superset_credits_covered,
        generated_title_version_proof,
        candidate_version_is_plain,
        proof_strength,
        artists_exact,
        artists_flexible,
        requested_guests,
        requested_performer_count,
        names,
        actual_version_components: observations,
        requested_version_components: request_observations,
        actual_version,
        requested_semantic,
        // Preserve Exact's review for an unverified catalog field, even
        // when the printed runtime is excluded from edition comparison.
        requested_version: catalog_version.unwrap_or(requested_version).to_owned(),
        actual_kind,
        requested_kind,
        runtime_only_version: printed_runtime.is_some(),
        runtime_only_extended_label,
        target_runtime,
        candidate_runtime,
        authoritative,
        credits_complete,
        verified_musicbrainz_credits_complete,
        request_credits_complete,
        lexical_credit_override,
        exact_recording_bound,
        topic_full,
        contextual_game_title,
        requires_fresh_credit_evidence: (caption_orientation.is_some()
            && meta["sourceMetadataOrigin"].as_str() != Some("ytDlpFullInfo"))
            || (album_accent_match && !verified_album_credits)
            || release_caption.is_some_and(|release| !release.fresh),
        linked,
        explicit_alt,
        full_album_content,
        cover_evidence,
        catalog_id_conflict,
        preview_too_short,
        complete_single_recording: authoritative
            && !candidate
                .chapters
                .as_ref()
                .is_some_and(|chapters| !chapters.is_empty())
            && meta["isPreview"].as_bool() != Some(true)
            && meta["isFullAlbum"].as_bool() != Some(true)
            && !["full album", "full concert", "full set", "medley"]
                .iter()
                .any(|phrase| norm(&candidate.title).contains(phrase)),
        complete_fresh_extractor_recording: candidate.provider == "youtube"
            && meta["provider"].as_str() == Some("youtube")
            && candidate.id.strip_prefix("youtube:").is_some_and(|id| {
                !id.is_empty() && meta["resolvedProviderId"].as_str() == Some(id)
            })
            && matches!(
                meta["sourceMetadataOrigin"].as_str(),
                Some("ytDlpCandidateMetadata" | "ytDlpFullInfo")
            )
            && !candidate
                .chapters
                .as_ref()
                .is_some_and(|chapters| !chapters.is_empty())
            && meta["isPreview"].as_bool() != Some(true)
            && meta["isFullAlbum"].as_bool() != Some(true)
            && !["full album", "full concert", "full set", "medley"]
                .iter()
                .any(|phrase| norm(&candidate.title).contains(phrase)),
        restricted: candidate.permission == "restricted",
        search_music_catalog: meta["playbackMusicCatalogCandidate"].as_bool() == Some(true),
        unresolved_annotation,
        unresolved_candidate_title_gloss,
        catalog_annotation_title_gloss,
        captured_distributor_collaboration,
        empty_title,
        empty_artist,
        conflicting_request_versions,
        conflicting_candidate_versions,
        request_identifier_conflict: request_identity.identifier_conflict,
        filename_observations_used: filename_observations.is_some(),
        accent_folded_performer_match,
        stage_name_credit_match,
        parsing_incomplete: !incomplete_parsing_sources.is_empty(),
        incomplete_parsing_sources,
        unverified_credit_hint,
        missing_performers,
        extra_performers,
        scoped_artist_credit_set_alias: verified_credit_set_alias.map(|alias| {
            ScopedArtistCreditSetAliasEvidence {
                provider: alias.provider.clone(),
                release_id: alias.release_id.clone(),
                requested_credits: alias.requested_credits.clone(),
                candidate_credits: alias.candidate_credits.clone(),
                artist_ids: alias.artist_ids.clone(),
                evidence_scope: alias.evidence_scope.clone(),
            }
        }),
        same_release,
        release_unconfirmed: classical_release_decides(track)
            && !classical_release_confirmed(track, candidate),
    }
}

/// Apply eligibility policy to prepared facts. This never reparses text or does I/O.
pub fn assess_prepared(
    input: &PreparedMatchInput,
    level: MatchLevel,
    stage: MatchStage,
) -> MatchAssessment {
    assess_prepared_with_options(input, level, stage, &FlexibleMatchingOptions::default())
}

pub fn assess_prepared_with_options(
    input: &PreparedMatchInput,
    level: MatchLevel,
    stage: MatchStage,
    options: &FlexibleMatchingOptions,
) -> MatchAssessment {
    crate::match_observation::observe_match(crate::match_observation::MatchPhase::Assess, || {
        assess_prepared_inner(input, level, stage, options)
    })
}

fn assess_prepared_inner(
    input: &PreparedMatchInput,
    level: MatchLevel,
    stage: MatchStage,
    options: &FlexibleMatchingOptions,
) -> MatchAssessment {
    let safe_options = FlexibleMatchingOptions::default();
    let options = if options.version == 1 {
        options
    } else {
        &safe_options
    };
    let facts = &input.facts;
    let policy = level.policy();
    if facts.request_identifier_conflict {
        return MatchAssessment {
            relationship: MatchRelationship::Unresolved,
            action: MatchAction::Enrich,
            alternative_kind: None,
            reasons: vec![MatchReason::ConflictingRequestIdentifiers],
            dimensions: facts.dimensions.clone(),
            proof_strength: ProofStrength::MetadataOnly,
            evidence: Some(compare_prepared(input)),
            playback_only: false,
        };
    }
    let MatchDimensions {
        title,
        guests,
        version,
        runtime,
        isrc,
        work,
        ..
    } = facts.dimensions;
    let artists = match level {
        MatchLevel::Exact => facts.artists_exact,
        MatchLevel::Balanced => facts.dimensions.artists,
        MatchLevel::Flexible => facts.artists_flexible,
    };
    let caption_hint = level == MatchLevel::Flexible
        && title == Comparison::Conflict
        && artists == Comparison::Unknown
        && facts.uncorroborated_title_first_caption;
    let title = if caption_hint {
        Comparison::Agree
    } else {
        title
    };
    // A runtime-only field does not specify an edition. Balanced and
    // Flexible can use the tightly corroborated source as a probable match.
    // Exact still needs an independent recording identifier for this case.
    let runtime_only_extension = facts.runtime_only_extended_label
        && (level != MatchLevel::Exact || facts.exact_recording_bound || isrc == Comparison::Agree)
        && title == Comparison::Agree
        && artists == Comparison::Agree
        && facts.requested_guests.is_empty()
        && facts.missing_performers.is_empty()
        && facts.extra_performers.is_empty()
        && isrc != Comparison::Conflict
        && !facts.conflicting_request_versions
        && !facts.conflicting_candidate_versions;
    let version = if runtime_only_extension {
        Comparison::Unknown
    } else {
        version
    };
    let legacy_unresolved_gloss_identity = policy.allow_catalog_runtime_exception
        && stage == MatchStage::Resolved
        && facts.unresolved_candidate_title_gloss
        && isrc == Comparison::Agree
        && runtime == Comparison::Agree
        && artists == Comparison::Agree
        && guests != Comparison::Conflict
        && version != Comparison::Conflict;
    let catalog_annotation_version_agrees = if facts.requested_semantic.is_empty() {
        facts.actual_version.is_empty()
    } else {
        version == Comparison::Agree
    };
    let catalog_annotation_gloss_identity = policy.allow_catalog_runtime_exception
        && stage == MatchStage::Resolved
        && facts.catalog_annotation_title_gloss
        && facts.complete_fresh_extractor_recording
        && facts.credits_complete
        && facts.missing_performers.is_empty()
        && facts.extra_performers.is_empty()
        && runtime == Comparison::Agree
        && artists == Comparison::Agree
        && guests != Comparison::Conflict
        && catalog_annotation_version_agrees
        && isrc != Comparison::Conflict
        && !facts.request_identifier_conflict
        && !facts.catalog_id_conflict
        && !facts.conflicting_request_versions
        && !facts.conflicting_candidate_versions
        && !facts.parsing_incomplete;
    let unresolved_gloss_identity =
        legacy_unresolved_gloss_identity || catalog_annotation_gloss_identity;
    let title_identity_matches = title == Comparison::Agree || unresolved_gloss_identity;
    let ComparisonFacts {
        requested_guests,
        names,
        actual_version,
        requested_semantic,
        requested_version,
        actual_kind,
        requested_kind,
        target_runtime,
        candidate_runtime,
        authoritative,
        credits_complete,
        verified_musicbrainz_credits_complete,
        request_credits_complete,
        lexical_credit_override,
        exact_recording_bound,
        topic_full,
        contextual_game_title,
        linked,
        explicit_alt,
        cover_evidence,
        catalog_id_conflict,
        preview_too_short,
        complete_single_recording,
        complete_fresh_extractor_recording,
        unresolved_annotation,
        empty_title,
        empty_artist,
        conflicting_request_versions,
        conflicting_candidate_versions,
        ..
    } = facts.clone();
    // Flexible only: fresh release fields bind the candidate to the requested
    // release, and title and runtime agree. A version tag printed on only one
    // side (a Topic upload dropping "- Live") then describes the same recording,
    // so it is unknown rather than a conflict. Tags on both sides still compare,
    // and a lone mix or cover tag still names a different recording.
    let same_release_one_sided_version = level == MatchLevel::Flexible
        && facts.same_release
        && title == Comparison::Agree
        && runtime == Comparison::Agree
        && isrc != Comparison::Conflict
        && !conflicting_request_versions
        && !conflicting_candidate_versions
        && requested_semantic.is_empty() != actual_version.is_empty()
        && {
            let lone = if requested_semantic.is_empty() {
                &actual_version
            } else {
                &requested_semantic
            };
            let category = crate::recording_identity::version_categories(lone);
            !category.mix && !category.cover
        };
    // Strict: on the same evidenced release, a descriptive label on one side
    // only ("Spanish Version", "Single Version": no live/remix/edit/cover or
    // other known facet) is not proof of a different recording either, but
    // Strict does not accept on it: the candidate needs more evidence.
    let same_release_descriptive_version = level == MatchLevel::Balanced
        && facts.same_release
        && title == Comparison::Agree
        && runtime == Comparison::Agree
        && isrc != Comparison::Conflict
        && !conflicting_request_versions
        && !conflicting_candidate_versions
        && requested_semantic.is_empty() != actual_version.is_empty()
        && {
            let lone = if requested_semantic.is_empty() {
                &actual_version
            } else {
                &requested_semantic
            };
            version_kinds(lone).is_empty()
                && !crate::recording_identity::is_release_version(lone)
                && !crate::recording_identity::version_categories(lone).known()
        };
    let version = if same_release_one_sided_version || same_release_descriptive_version {
        Comparison::Unknown
    } else {
        version
    };
    let version_is_requested = !requested_semantic.is_empty();
    // Explicit length alternatives are bounded independently in each direction.
    // Missing/invalid target or candidate runtime cannot satisfy this exception.
    let configured_length_alternative =
        target_runtime
            .zip(candidate_runtime)
            .is_some_and(|(requested, candidate)| {
                if !requested.is_finite()
                    || !candidate.is_finite()
                    || requested <= 0.0
                    || candidate <= 0.0
                {
                    return false;
                }
                let delta = candidate - requested;
                if delta < 0.0 {
                    -delta <= f64::from(options.max_shorter_by_seconds)
                } else {
                    delta <= f64::from(options.max_longer_by_seconds)
                }
            });
    // A caption with the full title and a description naming the complete
    // roster may run a little longer: such uploads often keep silence or an
    // announcement. Flexible only; a larger limit set by the user applies.
    let longer_roster_allowed = level == MatchLevel::Flexible
        && facts.longer_roster_lead
        && target_runtime
            .zip(candidate_runtime)
            .is_some_and(|(requested, candidate)| {
                let configured = if options.allow_different_lengths {
                    f64::from(options.max_longer_by_seconds)
                } else {
                    0.0
                };
                candidate - requested <= LONGER_ROSTER_UPLOAD_SECONDS.max(configured)
            });
    // `allow_different_lengths` only widens Flexible: its bounds add to the
    // usual tolerance and never remove a candidate the mode accepts with the
    // option off.
    let flexible_runtime_close = policy.allow_missing_guest_evidence
        && target_runtime
            .zip(candidate_runtime)
            .is_some_and(|(a, b)| (a - b).abs() <= 15.0_f64.max((a * 0.15).min(45.0)));
    let flexible_runtime_eligible = runtime == Comparison::Agree || flexible_runtime_close;
    let configured_length_conflict = level == MatchLevel::Flexible
        && options.allow_different_lengths
        && target_runtime.zip(candidate_runtime).is_some()
        && runtime != Comparison::Agree
        && !flexible_runtime_close
        && !configured_length_alternative;
    // A named performance or mix can share its title with a materially
    // different recording. Flexible's broad ordinary runtime tolerance must
    // not silently grant the separate different-lengths permission here.
    // An independently bound recording retains its existing identity policy.
    let requested_categories = crate::recording_identity::version_categories(&requested_semantic);
    let explicit_edition_length_conflict = level == MatchLevel::Flexible
        && (requested_categories.performance || requested_categories.mix)
        && !exact_recording_bound
        && runtime == Comparison::Conflict
        && !(options.allow_different_lengths && configured_length_alternative);
    let timing_near = target_runtime
        .zip(candidate_runtime)
        .is_some_and(|(a, b)| (a - b).abs() <= 2.0_f64.max((a * 0.03).min(8.0)));
    let credit_timing_agree = title == Comparison::Agree
        && artists == Comparison::Agree
        && (requested_guests.is_empty() || guests == Comparison::Agree)
        && version != Comparison::Conflict;
    let balanced_runtime_variance = policy.allow_catalog_runtime_exception
        && runtime == Comparison::Conflict
        && timing_near
        && (authoritative && credits_complete || topic_full)
        && credit_timing_agree;
    let balanced_search_variance = policy.allow_catalog_runtime_exception
        && stage == MatchStage::Search
        && facts.search_music_catalog
        && runtime == Comparison::Conflict
        && timing_near
        && credit_timing_agree;
    let contextual_game_runtime_plausible = contextual_game_title
        && title == Comparison::Agree
        && target_runtime.zip(candidate_runtime).is_some_and(|(a, b)| {
            (a - b).abs()
                <= if policy.allow_missing_guest_evidence {
                    15.0_f64.max((a * 0.15).min(45.0))
                } else {
                    2.0_f64.max(a * 0.02)
                }
        });
    let category_allowed = |version: &str| {
        let category = crate::recording_identity::version_categories(version);
        category.known()
            && (!category.release || options.allow_other_releases)
            && (!category.performance || options.allow_other_performances)
            && (!category.mix || options.allow_other_mixes)
            && (!category.cover || options.allow_other_artists)
    };
    let release_only_version = |version: &str| {
        let category = crate::recording_identity::version_categories(version);
        category.known()
            && category.release
            && !category.performance
            && !category.mix
            && !category.cover
    };
    // Only changed dimensions need permission: a different remaster of the
    // same live performance must not require permission to change performance.
    let changed_versions = facts
        .requested_version_components
        .iter()
        .filter(|value| !facts.actual_version_components.contains(value))
        .chain(
            facts
                .actual_version_components
                .iter()
                .filter(|value| !facts.requested_version_components.contains(value)),
        )
        .collect::<Vec<_>>();
    let version_alternative_allowed = version != Comparison::Conflict
        || changed_versions.iter().all(|value| category_allowed(value));
    let artist_alternative_allowed = (artists != Comparison::Conflict
        && guests != Comparison::Conflict)
        || options.allow_other_artists;
    let unknown_version_substitute = level == MatchLevel::Flexible
        && stage == MatchStage::Resolved
        && version_is_requested
        && version == Comparison::Unknown
        && actual_version.is_empty()
        // Apply only the option categories named by the requested version.
        // A restored/remastered release alternative must not require unrelated
        // permissions for live performances and mixes.
        && category_allowed(&requested_semantic)
        && (complete_single_recording
            || complete_fresh_extractor_recording
            || exact_recording_bound)
        && (exact_recording_bound || credits_complete)
        && artists == Comparison::Agree
        && guests != Comparison::Conflict
        && title == Comparison::Agree
        && !unresolved_annotation
        && !facts.parsing_incomplete
        && isrc != Comparison::Conflict
        && flexible_runtime_eligible;
    // When every version category is explicitly enabled, a fresh, source-ID
    // bound single YouTube recording with exact known title/performer evidence
    // and runtime agreement or an explicitly allowed bounded duration may be
    // accepted as an unspecified-version alternative. This does not claim its
    // performer list is complete or unlock artist changes, missing runtime,
    // or weakly sourced candidates.
    let broad_unversioned_alternative = level == MatchLevel::Flexible
        && stage == MatchStage::Resolved
        && options.allow_other_releases
        && options.allow_other_performances
        && options.allow_other_mixes
        && version_is_requested
        && version == Comparison::Unknown
        && actual_version.is_empty()
        && facts.complete_fresh_extractor_recording
        && title == Comparison::Agree
        && artists == Comparison::Agree
        && (runtime == Comparison::Agree
            || options.allow_different_lengths && configured_length_alternative)
        && target_runtime.is_some()
        && candidate_runtime.is_some()
        && facts.missing_performers.is_empty()
        && facts.extra_performers.is_empty()
        && (requested_guests.is_empty() || guests == Comparison::Agree)
        && !facts.request_identifier_conflict
        && !catalog_id_conflict
        && isrc != Comparison::Conflict
        && !conflicting_request_versions
        && !conflicting_candidate_versions
        && !facts.parsing_incomplete
        && !unresolved_annotation;
    // A fresh, source-ID-bound recording can prove a permitted release-only
    // alternative without claiming its observed performer rows are exhaustive.
    // All named artist, runtime, guest, and identifier conflicts remain hard
    // guards; other Flexible categories do not need unrelated permissions.
    let known_release_alternative = level == MatchLevel::Flexible
        && stage == MatchStage::Resolved
        && options.allow_other_releases
        && version == Comparison::Conflict
        && !requested_semantic.is_empty()
        && !actual_version.is_empty()
        && release_only_version(&requested_semantic)
        && release_only_version(&actual_version)
        && facts.complete_fresh_extractor_recording
        && title == Comparison::Agree
        && artists == Comparison::Agree
        && target_runtime.is_some()
        && candidate_runtime.is_some()
        && (runtime == Comparison::Agree
            || options.allow_different_lengths && configured_length_alternative)
        && facts.missing_performers.is_empty()
        && facts.extra_performers.is_empty()
        && (requested_guests.is_empty() || guests == Comparison::Agree)
        && !facts.request_identifier_conflict
        && !catalog_id_conflict
        && isrc != Comparison::Conflict
        && !conflicting_request_versions
        && !conflicting_candidate_versions
        && !facts.parsing_incomplete
        && !unresolved_annotation;
    // Flat search metadata is eligible for inspection only; the resolved
    // branch above still requires fresh metadata bound to the source ID.
    let known_release_search_inspection = level == MatchLevel::Flexible
        && stage == MatchStage::Search
        && options.allow_other_releases
        && version == Comparison::Conflict
        && !requested_semantic.is_empty()
        && !actual_version.is_empty()
        && release_only_version(&requested_semantic)
        && release_only_version(&actual_version)
        && title == Comparison::Agree
        && artists != Comparison::Conflict
        && guests != Comparison::Conflict
        && target_runtime.is_some()
        && candidate_runtime.is_some()
        && (runtime == Comparison::Agree
            || options.allow_different_lengths && configured_length_alternative)
        && !facts.request_identifier_conflict
        && !catalog_id_conflict
        && isrc != Comparison::Conflict
        && !conflicting_request_versions
        && !conflicting_candidate_versions
        && !facts.parsing_incomplete
        && !unresolved_annotation;
    let identified_alternative = unknown_version_substitute
        || broad_unversioned_alternative
        || known_release_alternative
        || version == Comparison::Conflict
        || artists == Comparison::Conflict
        || guests == Comparison::Conflict
        || (runtime == Comparison::Conflict
            && !flexible_runtime_close
            && options.allow_different_lengths
            && configured_length_alternative);
    let alternative = policy.allow_identified_alternatives
        && identified_alternative
        && version_alternative_allowed
        && artist_alternative_allowed
        && title == Comparison::Agree
        && (!(artists == Comparison::Conflict
            || guests == Comparison::Conflict
            || actual_kind == "cover")
            || linked
            || cover_evidence)
        && (artists == Comparison::Agree || options.allow_other_artists && credits_complete)
        && (linked
            || explicit_alt
            || authoritative
            || exact_recording_bound
            || credits_complete
            || broad_unversioned_alternative
            || known_release_alternative)
        && (flexible_runtime_eligible
            || options.allow_different_lengths
                && complete_single_recording
                && credits_complete
                && configured_length_alternative
                && candidate_runtime.is_some_and(|seconds| seconds > 30.0))
        && (options.allow_other_artists && credits_complete
            || requested_guests.is_empty()
            || guests == Comparison::Agree
            || guests == Comparison::Unknown);
    let mut reasons = Vec::new();
    if facts.unverified_credit_hint {
        reasons.push(MatchReason::TitleCreditHintUnverified);
    }
    for (c, r) in [
        (title, MatchReason::TitleAgrees),
        (artists, MatchReason::ArtistAgrees),
        (guests, MatchReason::GuestAgrees),
        (version, MatchReason::VersionAgrees),
        (runtime, MatchReason::RuntimeAgrees),
        (isrc, MatchReason::IsrcAgrees),
        (work, MatchReason::WorkLinked),
    ] {
        if c == Comparison::Agree {
            reasons.push(r);
        }
    }
    if guests == Comparison::Conflict {
        reasons.push(MatchReason::GuestConflict);
    }
    if !requested_guests.is_empty() && guests == Comparison::Unknown {
        reasons.push(MatchReason::GuestMissing);
    }
    if version == Comparison::Conflict {
        reasons.push(MatchReason::VersionConflict);
    }
    if runtime == Comparison::Conflict {
        reasons.push(MatchReason::RuntimeConflict);
        if balanced_runtime_variance || longer_roster_allowed {
            reasons.push(MatchReason::RuntimeVarianceAccepted);
        }
    }
    if configured_length_conflict {
        reasons.push(MatchReason::DurationLimitExceeded);
    }
    // This describes unavailable policy evidence, not a new rejection rule.
    if level == MatchLevel::Flexible
        && options.allow_different_lengths
        && target_runtime.zip(candidate_runtime).is_none()
    {
        reasons.push(MatchReason::DurationLimitUnavailable);
    }
    if broad_unversioned_alternative || same_release_one_sided_version {
        reasons.push(MatchReason::UnspecifiedVersionAllowed);
    }
    if isrc == Comparison::Conflict {
        reasons.push(MatchReason::IsrcConflict);
    }
    if work == Comparison::Conflict {
        reasons.push(MatchReason::SoundtrackWorkConflict);
    }
    if facts.filename_observations_used {
        reasons.push(MatchReason::FilenameCaptionOnly);
    }
    if title == Comparison::Conflict {
        reasons.push(MatchReason::TitleConflict);
    }
    if artists == Comparison::Conflict {
        reasons.push(MatchReason::ArtistConflict);
    }
    if facts.restricted {
        reasons.push(MatchReason::PermissionRestricted);
    }
    if preview_too_short {
        reasons.push(MatchReason::PreviewTooShort);
    }
    if facts.full_album_content {
        reasons.push(MatchReason::FullAlbumContent);
    }
    if catalog_id_conflict {
        reasons.push(MatchReason::SourceIdentityConflict);
    }
    let only_credit_line_or_request_credit_incomplete =
        !facts.incomplete_parsing_sources.is_empty()
            && facts.incomplete_parsing_sources.iter().all(|source| {
                matches!(
                    source.as_str(),
                    "request:provenance.artistCredits"
                        | "candidate:sourceMetadata.artist"
                        | "candidate:sourceMetadata.descriptionCreditLine"
                        | "candidate:sourceMetadata.identityMetadata"
                )
            });
    let superset_runtime_close =
        target_runtime
            .zip(candidate_runtime)
            .is_some_and(|(target, actual)| {
                let tolerance = if target > 200.0 {
                    (target * 0.01).max(2.0)
                } else {
                    2.0
                };
                (actual - target).abs() <= tolerance
            });
    let topic_credit_superset = matches!(level, MatchLevel::Balanced | MatchLevel::Flexible)
        && stage == MatchStage::Resolved
        && facts.parsing_incomplete
        && only_credit_line_or_request_credit_incomplete
        && facts.topic_credit_superset_official
        && title == Comparison::Agree
        && facts.topic_credit_superset_credits_covered
        && facts.missing_performers.is_empty()
        && (requested_guests.is_empty() || guests == Comparison::Agree)
        && guests != Comparison::Conflict
        && superset_runtime_close
        && !alternative
        && version != Comparison::Conflict
        && (!version_is_requested || version == Comparison::Agree)
        && isrc != Comparison::Conflict
        && !facts.request_identifier_conflict
        && !facts.catalog_id_conflict
        && !facts.full_album_content
        && !facts.restricted
        && !facts.preview_too_short
        && !unresolved_annotation
        && !facts.empty_title
        && !facts.empty_artist
        && !facts.conflicting_request_versions
        && !facts.conflicting_candidate_versions
        && (facts.extra_performers.is_empty() || facts.candidate_version_is_plain);
    // The broad Flexible timing tolerance is for the same song. An unrequested
    // remix needs its own length permission, just like a requested named mix.
    let unrequested_variant = level == MatchLevel::Flexible
        && requested_semantic.is_empty()
        && !exact_recording_bound
        && isrc != Comparison::Agree
        && ((actual_kind == "instrumental" && target_runtime.is_none())
            || (actual_kind == "remix"
                && runtime == Comparison::Conflict
                && !(options.allow_different_lengths && configured_length_alternative)));
    let hard_conflict = unrequested_variant
        || catalog_id_conflict
        || facts.full_album_content
        || facts.restricted
        || preview_too_short
        || configured_length_conflict
        || facts.longer_roster_caption && !longer_roster_allowed
        || explicit_edition_length_conflict
        || title == Comparison::Conflict
        || work == Comparison::Conflict
        || (artists == Comparison::Conflict && !alternative && !topic_credit_superset)
        || (guests == Comparison::Conflict && !alternative)
        || (runtime == Comparison::Conflict
            && !alternative
            && !(facts.longer_roster_caption && longer_roster_allowed)
            && !flexible_runtime_close
            && !balanced_runtime_variance
            && !balanced_search_variance
            && !topic_credit_superset)
        || (isrc == Comparison::Conflict && !alternative)
        || (version == Comparison::Conflict
            && !alternative
            && !known_release_search_inspection
            && !conflicting_request_versions
            && !conflicting_candidate_versions
            && !unresolved_annotation);
    let enough = title_identity_matches
        && artists == Comparison::Agree
        && (requested_guests.is_empty()
            || guests == Comparison::Agree
            || policy.allow_missing_guest_evidence && guests == Comparison::Unknown);
    let flexible_unknown_runtime = level == MatchLevel::Flexible
        && options.allow_unknown_length
        && runtime == Comparison::Unknown
        && title == Comparison::Agree
        && artists == Comparison::Agree
        && credits_complete
        && (requested_guests.is_empty() || guests == Comparison::Agree)
        && version != Comparison::Conflict
        && !facts.filename_observations_used;
    let flexible_evidence = policy.allow_missing_guest_evidence
        && title_identity_matches
        && artists == Comparison::Agree
        && (requested_guests.is_empty()
            || guests == Comparison::Agree
            || guests == Comparison::Unknown)
        && guests != Comparison::Conflict
        && isrc != Comparison::Conflict
        && (version != Comparison::Conflict || alternative)
        && (flexible_runtime_eligible
            || options.allow_different_lengths && configured_length_alternative
            || flexible_unknown_runtime
            // A request without a runtime needs the evidence Strict asks
            // for (complete credits or an identifier), unless the user
            // allowed unknown lengths.
            || target_runtime.is_none()
                && candidate_runtime.is_some_and(|duration| duration > 30.0)
                && (options.allow_unknown_length
                    || credits_complete
                    || exact_recording_bound
                    || isrc == Comparison::Agree));
    let full_credits = credits_complete && !names.is_empty();
    let balanced_catalog_ok =
        policy.allow_catalog_runtime_exception && authoritative && full_credits;
    let balanced_missing_runtime_ok = policy.allow_catalog_runtime_exception
        && target_runtime.is_none()
        && candidate_runtime.is_some_and(|duration| duration > 30.0)
        && title == Comparison::Agree
        && artists == Comparison::Agree
        && (requested_guests.is_empty() || guests == Comparison::Agree)
        && credits_complete
        && version != Comparison::Conflict;
    let identity_exact = ((!runtime_only_extension
        || exact_recording_bound
        || isrc == Comparison::Agree)
        && !facts.filename_observations_used
        && (exact_recording_bound || isrc == Comparison::Agree || runtime == Comparison::Agree))
        && (!version_is_requested || version == Comparison::Agree);
    // A validated Soulseek path and filename are caption evidence, not a
    // recording identifier. Balanced/Flexible may still accept the usual
    // title, performer, runtime and requested-version/guest agreement as Probable.
    let filename_caption_match = facts.filename_observations_used
        && stage == MatchStage::Resolved
        && title == Comparison::Agree
        && artists == Comparison::Agree
        && runtime == Comparison::Agree
        && (requested_guests.is_empty() || guests == Comparison::Agree)
        && (!version_is_requested || version == Comparison::Agree)
        && !alternative;
    let unbound_unrequested_credits = !facts.extra_performers.is_empty()
        && !request_credits_complete
        && !exact_recording_bound
        && isrc != Comparison::Agree;
    let balanced_open_credit_match = unbound_unrequested_credits
        && (facts.credits_complete
            || facts.captured_distributor_collaboration
                && stage == MatchStage::Resolved
                && level == MatchLevel::Balanced
                && facts.missing_performers.is_empty()
                && version == Comparison::Agree)
        && title == Comparison::Agree
        && artists == Comparison::Agree
        && runtime == Comparison::Agree
        && guests != Comparison::Conflict
        && version != Comparison::Conflict
        && isrc != Comparison::Conflict
        && !facts.request_identifier_conflict
        && !facts.catalog_id_conflict;
    let mut relationship = if hard_conflict {
        MatchRelationship::Unresolved
    } else if alternative {
        MatchRelationship::Alternative
    } else if runtime_only_extension && !identity_exact {
        MatchRelationship::Probable
    } else if filename_caption_match && level != MatchLevel::Exact {
        MatchRelationship::Probable
    } else if topic_credit_superset {
        MatchRelationship::Probable
    } else if enough
        && identity_exact
        && !unresolved_gloss_identity
        && !unbound_unrequested_credits
        && (requested_guests.is_empty() || guests == Comparison::Agree)
    {
        MatchRelationship::Exact
    } else if enough && identity_exact {
        MatchRelationship::Probable
    } else if balanced_open_credit_match {
        MatchRelationship::Probable
    } else if enough
        && (balanced_runtime_variance
            || balanced_search_variance
            || balanced_catalog_ok
            || balanced_missing_runtime_ok
            || version == Comparison::Agree
            || authoritative)
    {
        MatchRelationship::Probable
    } else if flexible_evidence {
        MatchRelationship::Probable
    } else {
        MatchRelationship::Unresolved
    };
    // In Exact mode, matching the known members of a multi-performer request
    // does not prove that either side supplied the whole credit set. Preserve
    // the artist dimension as Agree, but require candidate-side completeness
    // or a strong recording identifier before lexical-only evidence can call
    // that coverage Exact.
    let multi_performer_request = facts.requested_performer_count > 1;
    if level == MatchLevel::Exact
        && relationship == MatchRelationship::Exact
        && multi_performer_request
        && !credits_complete
        && !exact_recording_bound
        && isrc != Comparison::Agree
        && (!request_credits_complete || lexical_credit_override)
    {
        relationship = MatchRelationship::Unresolved;
    }
    if policy.require_structured_credits
        && (runtime == Comparison::Unknown && isrc != Comparison::Agree && !exact_recording_bound
            || version_is_requested && version == Comparison::Unknown)
    {
        relationship = MatchRelationship::Unresolved;
    }
    // A version marker on the candidate that is absent from the request is a
    // version conflict and must never be classed above Inspect/Alternative.
    if version == Comparison::Conflict
        && requested_semantic.is_empty()
        && !actual_version.is_empty()
        && matches!(
            relationship,
            MatchRelationship::Exact | MatchRelationship::Probable
        )
    {
        relationship = MatchRelationship::Unresolved;
    }
    let mut action = if hard_conflict {
        MatchAction::Reject
    } else if contextual_game_title
        && stage == MatchStage::Search
        && !contextual_game_runtime_plausible
    {
        MatchAction::Reject
    } else if stage == MatchStage::Search {
        if title == Comparison::Agree && (artists != Comparison::Conflict || alternative) {
            MatchAction::Inspect
        } else {
            MatchAction::Reject
        }
    } else if requested_kind.is_empty()
        && !actual_kind.is_empty()
        && !alternative
        && !runtime_only_extension
        && !same_release_one_sided_version
    {
        MatchAction::Reject
    } else if version_is_requested
        && actual_version.is_empty()
        && !facts.generated_title_version_proof
        && !unknown_version_substitute
        && !broad_unversioned_alternative
        && !same_release_one_sided_version
    {
        MatchAction::Enrich
    } else if policy.require_structured_credits
        && version_is_requested
        && version == Comparison::Unknown
    {
        MatchAction::Inspect
    } else if policy.require_structured_credits
        && !requested_version.is_empty()
        && requested_semantic.is_empty()
        && !runtime_only_extension
        && (!facts.runtime_only_version || (!exact_recording_bound && isrc != Comparison::Agree))
    {
        MatchAction::Inspect
    } else if policy.require_structured_credits
        && version_is_requested
        && artists == Comparison::Unknown
    {
        MatchAction::Inspect
    } else if level == MatchLevel::Exact
        && !facts.extra_performers.is_empty()
        && !exact_recording_bound
        && relationship == MatchRelationship::Probable
    {
        MatchAction::Inspect
    } else {
        match relationship {
            MatchRelationship::Exact => MatchAction::Accept,
            MatchRelationship::Probable
                if authoritative && full_credits && policy.allow_catalog_runtime_exception =>
            {
                MatchAction::Accept
            }
            MatchRelationship::Probable if balanced_missing_runtime_ok => MatchAction::Accept,
            MatchRelationship::Probable if balanced_runtime_variance => MatchAction::Accept,
            MatchRelationship::Probable if runtime_only_extension => MatchAction::Accept,
            MatchRelationship::Probable if balanced_open_credit_match => MatchAction::Accept,
            MatchRelationship::Probable if unresolved_gloss_identity => MatchAction::Accept,
            MatchRelationship::Probable if filename_caption_match && level != MatchLevel::Exact => {
                MatchAction::Accept
            }
            MatchRelationship::Probable if topic_credit_superset => MatchAction::Accept,
            // The distributor's own dated performance title equals the request
            // and the runtime agrees: a conductor or ensemble the request omits
            // does not make it another recording.
            MatchRelationship::Probable
                if facts.generated_title_version_proof
                    && isrc != Comparison::Conflict
                    && !facts.parsing_incomplete =>
            {
                MatchAction::Accept
            }
            MatchRelationship::Probable
                if policy.allow_missing_guest_evidence
                    && (flexible_evidence
                        || !requested_guests.is_empty() && guests == Comparison::Unknown) =>
            {
                MatchAction::Accept
            }
            MatchRelationship::Probable => MatchAction::Enrich,
            MatchRelationship::Alternative => MatchAction::Accept,
            MatchRelationship::Unresolved
                if title == Comparison::Agree && artists == Comparison::Unknown =>
            {
                MatchAction::Enrich
            }
            MatchRelationship::Unresolved => MatchAction::Inspect,
        }
    };
    if stage == MatchStage::Resolved
        && (facts.requires_fresh_credit_evidence || same_release_descriptive_version)
        && action != MatchAction::Reject
    {
        action = MatchAction::Enrich;
    }
    let uncertainty = caption_hint
        || (facts.parsing_incomplete && !topic_credit_superset)
        || unresolved_annotation && !unresolved_gloss_identity
        || empty_title
        || empty_artist
        || conflicting_request_versions
        || conflicting_candidate_versions;
    if facts.parsing_incomplete {
        reasons.push(MatchReason::ParsingIncomplete);
    }
    if unresolved_annotation {
        reasons.push(MatchReason::UnresolvedAnnotation);
    }
    if empty_title || empty_artist {
        reasons.push(MatchReason::EmptyIdentityKey);
    }
    if conflicting_request_versions {
        reasons.push(MatchReason::ConflictingRequestVersions);
    }
    if conflicting_candidate_versions {
        reasons.push(MatchReason::ConflictingCandidateVersions);
    }
    if uncertainty && !hard_conflict {
        relationship = MatchRelationship::Unresolved;
        action = if stage == MatchStage::Search {
            MatchAction::Inspect
        } else {
            MatchAction::Enrich
        };
    }
    // Another recording of a classical work by the same performer, studio or
    // live, is "another performance": played only when the user allows those,
    // otherwise left for the user to choose. The requested release wins.
    let mut other_performance = false;
    if facts.release_unconfirmed
        && !exact_recording_bound
        && isrc != Comparison::Agree
        && !hard_conflict
        && title == Comparison::Agree
    {
        other_performance = level == MatchLevel::Flexible
            && stage == MatchStage::Resolved
            && options.allow_other_performances
            && artists == Comparison::Agree
            && guests != Comparison::Conflict
            && version != Comparison::Conflict
            && (flexible_runtime_eligible
                || options.allow_different_lengths && configured_length_alternative);
        if other_performance {
            relationship = MatchRelationship::Alternative;
            action = MatchAction::Accept;
        } else {
            relationship = MatchRelationship::Unresolved;
            if action == MatchAction::Accept {
                action = MatchAction::Inspect;
            }
        }
        reasons.push(MatchReason::ReleaseUnconfirmed);
    }
    if relationship == MatchRelationship::Unresolved && reasons.is_empty() {
        reasons.push(MatchReason::InsufficientEvidence);
    }
    let unknown_release_substitute = unknown_version_substitute
        && (norm(&requested_semantic).contains("restored edition")
            || norm(&requested_semantic).contains("remaster"));
    let alternative_kind = if relationship != MatchRelationship::Alternative
        || action != MatchAction::Accept
        || broad_unversioned_alternative
        || unknown_version_substitute && !unknown_release_substitute
    {
        None
    } else if other_performance {
        Some(AlternativeKind::Performance)
    } else if artists == Comparison::Conflict
        || guests == Comparison::Conflict
        || actual_kind == "cover"
    {
        Some(AlternativeKind::OtherArtist)
    } else {
        if changed_versions
            .iter()
            .any(|value| crate::recording_identity::version_categories(value).mix)
        {
            Some(AlternativeKind::Remix)
        } else if changed_versions
            .iter()
            .any(|value| crate::recording_identity::version_categories(value).performance)
        {
            Some(AlternativeKind::Performance)
        } else if changed_versions
            .iter()
            .any(|value| crate::recording_identity::version_categories(value).release)
        {
            Some(AlternativeKind::Release)
        } else {
            None
        }
    };
    let mut evidence = compare_prepared(input);
    evidence.dimensions.version = version;
    evidence.topic_credit_superset = topic_credit_superset;
    if caption_hint {
        evidence.dimensions.title = title;
    }
    // Report the same-release performer superset that Flexible accepted.
    if level == MatchLevel::Flexible
        && facts.same_release
        && artists == Comparison::Agree
        && evidence.dimensions.artists == Comparison::Conflict
        || topic_credit_superset && evidence.dimensions.artists == Comparison::Conflict
    {
        evidence.dimensions.artists = Comparison::Agree;
    }
    MatchAssessment {
        relationship,
        action,
        alternative_kind,
        reasons,
        dimensions: evidence.dimensions.clone(),
        proof_strength: facts.proof_strength,
        evidence: Some(evidence),
        playback_only: false,
    }
}

pub fn assess(
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
) -> MatchAssessment {
    assess_prepared_with_options(
        &prepare(track, candidate),
        level,
        stage,
        &FlexibleMatchingOptions::default(),
    )
}

pub fn assess_with_options(
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    options: &FlexibleMatchingOptions,
) -> MatchAssessment {
    assess_prepared_with_options(&prepare(track, candidate), level, stage, options)
}

/// Order eligible alternatives before proof and runtime tie-breakers.
pub fn alternative_rank(assessment: &MatchAssessment, track: &Track, candidate: &Candidate) -> u8 {
    if assessment.relationship != MatchRelationship::Alternative {
        return 0;
    }
    if let Some(kind) = assessment.alternative_kind {
        return match kind {
            AlternativeKind::Release => 1,
            AlternativeKind::Performance => 2,
            AlternativeKind::Remix => 3,
            AlternativeKind::OtherArtist => 4,
        };
    }
    if assessment.dimensions.artists == Comparison::Conflict
        || assessment.dimensions.guests == Comparison::Conflict
    {
        return 4;
    }
    let metadata = candidate.source_metadata.as_ref().unwrap_or(&Value::Null);
    let title = metadata["track"]
        .as_str()
        .or(metadata["catalogTitle"].as_str())
        .unwrap_or(&candidate.title);
    let mut labels = parse_recording_text(title)
        .semantic_versions()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    for field in ["version", "mix", "performanceVersion"] {
        if let Some(value) = metadata[field].as_str() {
            labels.push(value.to_owned());
        }
    }
    if let Some(version) = track.version.as_deref() {
        labels.push(version.to_owned());
    }
    labels.extend(
        parse_recording_text(&track.title)
            .semantic_versions()
            .map(str::to_owned),
    );
    if labels
        .iter()
        .any(|value| crate::recording_identity::version_categories(value).mix)
    {
        3
    } else if labels.iter().any(|value| {
        let c = crate::recording_identity::version_categories(value);
        c.performance || c.cover
    }) {
        2
    } else {
        1
    }
}

/// Assess against an exact-recording-bound release rendering. This changes
/// comparison facts only; evidence retains the original request metadata.
pub fn assess_with_primary_credit_override(
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    primary_credit_override: &[String],
) -> MatchAssessment {
    assess_prepared_with_options(
        &prepare_with_primary_credit_override(
            track,
            candidate,
            Some(primary_credit_override),
            false,
            None,
            None,
        ),
        level,
        stage,
        &FlexibleMatchingOptions::default(),
    )
}

pub fn assess_with_primary_credit_override_and_options(
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    primary_credit_override: &[String],
    options: &FlexibleMatchingOptions,
) -> MatchAssessment {
    assess_prepared_with_options(
        &prepare_with_primary_credit_override(
            track,
            candidate,
            Some(primary_credit_override),
            false,
            None,
            None,
        ),
        level,
        stage,
        options,
    )
}

/// Assess using a request-scoped lexical artist rendering. Its names may
/// resolve artist spelling and guest identity for matching, but they cannot
/// establish source completeness by themselves.
pub fn assess_with_lexical_credit_override_and_options(
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    lexical_credit_names: &[String],
    options: &FlexibleMatchingOptions,
) -> MatchAssessment {
    assess_prepared_with_options(
        &prepare_with_lexical_credit_override(track, candidate, lexical_credit_names),
        level,
        stage,
        options,
    )
}

/// Compare against an exact recording's validated release title and ordered
/// credits while leaving the source and candidate observations untouched.
pub fn assess_with_scoped_occurrence_title_and_credit(
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    primary_credit_override: &[String],
) -> MatchAssessment {
    assess_prepared_with_options(
        &prepare_with_primary_credit_override(
            track,
            candidate,
            Some(primary_credit_override),
            true,
            None,
            None,
        ),
        level,
        stage,
        &FlexibleMatchingOptions::default(),
    )
}

pub fn assess_with_scoped_occurrence_title_and_credit_and_options(
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    primary_credit_override: &[String],
    options: &FlexibleMatchingOptions,
) -> MatchAssessment {
    assess_prepared_with_options(
        &prepare_with_primary_credit_override(
            track,
            candidate,
            Some(primary_credit_override),
            true,
            None,
            None,
        ),
        level,
        stage,
        options,
    )
}

/// Compare a request performer against one candidate performer only when the
/// caller has verified that both exact names belong to the same unique artist
/// profile. The request's original structured credits remain in evidence.
pub fn assess_with_scoped_artist_name_alias(
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    requested_name: &str,
    candidate_name: &str,
) -> MatchAssessment {
    assess_prepared_with_options(
        &prepare_with_primary_credit_override(
            track,
            candidate,
            None,
            false,
            Some((requested_name, candidate_name)),
            None,
        ),
        level,
        stage,
        &FlexibleMatchingOptions::default(),
    )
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
    assess_prepared_with_options(
        &prepare_with_primary_credit_override(
            track,
            candidate,
            None,
            false,
            Some((requested_name, candidate_name)),
            None,
        ),
        level,
        stage,
        options,
    )
}

/// Assess a candidate credit rendering only when a private Discogs context
/// has matched the full ordered request credit set to this exact caption.
pub fn assess_with_scoped_artist_credit_set_variant(
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    variant: &crate::recording_identity::VerifiedArtistCreditSetVariant,
) -> MatchAssessment {
    assess_prepared_with_options(
        &prepare_with_primary_credit_override(track, candidate, None, false, None, Some(variant)),
        level,
        stage,
        &FlexibleMatchingOptions::default(),
    )
}

pub fn assess_with_scoped_artist_credit_set_variant_and_options(
    track: &Track,
    candidate: &Candidate,
    level: MatchLevel,
    stage: MatchStage,
    variant: &crate::recording_identity::VerifiedArtistCreditSetVariant,
    options: &FlexibleMatchingOptions,
) -> MatchAssessment {
    assess_prepared_with_options(
        &prepare_with_primary_credit_override(track, candidate, None, false, None, Some(variant)),
        level,
        stage,
        options,
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_work_repeated_before_the_composer_matches_like_the_single_title() {
        use super::*;
        let single = "Beethoven: Symphony No. 5 in C Minor, Op. 67: I. Allegro con brio";
        let track = |title: String| Track {
            title,
            artist: "Berliner Philharmoniker".into(),
            duration_seconds: Some(432.),
            ..Default::default()
        };
        let doubled = format!("Symphony No. 5 in C Minor, Op. 67 : {single}");
        let action = |track: &Track, title: &str| {
            let candidate = Candidate {
                id: "youtube:6cbFlkRu54I".into(),
                provider: "youtube".into(),
                title: title.into(),
                uploader: Some("Berliner Philharmoniker - Topic".into()),
                duration_seconds: Some(434.),
                source_metadata: Some(serde_json::json!({
                    "provider":"youtube", "track":title, "channel":"Berliner Philharmoniker - Topic",
                    "artists":["Berliner Philharmoniker"], "artistCount":1
                })),
                ..Default::default()
            };
            assess(
                track,
                &candidate,
                MatchLevel::Balanced,
                MatchStage::Resolved,
            )
            .action
        };
        assert_eq!(action(&track(doubled.clone()), single), MatchAction::Accept);
        for other in [
            "Beethoven: Symphony No. 5 in C Minor, Op. 67: II. Andante con moto",
            "Beethoven: Symphony No. 7 in A Major, Op. 92: I. Allegro con brio",
        ] {
            assert_ne!(action(&track(doubled.clone()), other), MatchAction::Accept);
            assert_ne!(action(&track(single.into()), other), MatchAction::Accept);
        }
    }

    #[test]
    fn captured_nipsey_feature_group_requires_each_actual_performer() {
        use super::*;
        let info: serde_json::Value = serde_json::from_str(include_str!(
            "../../../src-tauri/tests/fixtures/nipsey-i-just-wanna-know-public-metadata.json"
        ))
        .unwrap();
        let track = Track {
            title: info["title"].as_str().unwrap().into(),
            artist: "Nipsey Hussle, Bino Rideaux".into(),
            duration_seconds: Some(226.232),
            ..Default::default()
        };
        let candidate = Candidate {
            id: "youtube:xLYVp_i_bYA".into(),
            provider: "youtube".into(),
            title: track.title.clone(),
            duration_seconds: Some(226.),
            source_metadata: Some(
                serde_json::json!({"provider":"youtube", "track":info["track"],
                "channel":info["channel"],"channelId":info["channel_id"],"channelIsVerified":true,
                "artists":info["artists"],"artistCount":4}),
            ),
            ..Default::default()
        };
        for level in [MatchLevel::Balanced, MatchLevel::Flexible] {
            assert_eq!(
                assess(&track, &candidate, level, MatchStage::Resolved).action,
                MatchAction::Accept
            );
            for bad in [
                serde_json::json!(["Nipsey Hussle", "Bino Rideaux", "Ty Dolla $ign"]),
                serde_json::json!([
                    "Nipsey Hussle",
                    "Wrong Main Artist",
                    "Ty Dolla $ign",
                    "Cardi B"
                ]),
                serde_json::json!(["Nipsey Hussle", "Bino Rideaux", "Other Guest", "Cardi B"]),
            ] {
                let mut wrong = candidate.clone();
                wrong.source_metadata.as_mut().unwrap()["artists"] = bad;
                assert_ne!(
                    assess(&track, &wrong, level, MatchStage::Resolved).action,
                    MatchAction::Accept
                );
            }
            let mut wrong = candidate.clone();
            wrong.title.push_str(" (Live)");
            wrong.source_metadata.as_mut().unwrap()["track"] = serde_json::json!(wrong.title);
            assert_ne!(
                assess(&track, &wrong, level, MatchStage::Resolved).action,
                MatchAction::Accept
            );
        }
    }
    use super::*;
    use serde_json::json;

    #[test]
    fn exact_release_lexical_artist_spelling_matches_title_only_candidate_without_identity_proof() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../src-tauri/fixtures/travelling-song-spotify-request.json"
        ))
        .unwrap();
        let request: Track = serde_json::from_value(fixture["tracks"][0].clone()).unwrap();
        let candidate_title = "Quantic, Alice Russell - Travelling Song - feat. The Combo Bárbaro";
        let candidate = Candidate {
            provider: "youtube".into(),
            id: "youtube:x5JgogqFYOM".into(),
            url: "https://www.youtube.com/watch?v=x5JgogqFYOM".into(),
            title: candidate_title.into(),
            uploader: Some("TruThoughtsJukeBox".into()),
            duration_seconds: Some(284.0),
            source_metadata: Some(json!({
                "provider":"youtube",
                "resolvedProviderId":"x5JgogqFYOM",
                "sourceMetadataOrigin":"ytDlpCandidateMetadata",
                "duration":284.0,
                "artists":null,"artist":null,"album":null,"isrc":null
            })),
            ..Candidate::default()
        };
        let mut resolved_candidate = candidate.clone();
        // Model the production Search -> Resolved metadata-origin transition
        // without adding artist, album, ISRC, track, or catalogTitle facts.
        resolved_candidate.source_metadata.as_mut().unwrap()["sourceMetadataOrigin"] =
            json!("ytDlpFullInfo");
        let lexical_credits = vec![
            "Quantic".to_owned(),
            "Alice Russell".to_owned(),
            "The Combo Bárbaro".to_owned(),
        ];
        let options = FlexibleMatchingOptions::default();
        for level in [
            MatchLevel::Exact,
            MatchLevel::Balanced,
            MatchLevel::Flexible,
        ] {
            let search = assess_with_lexical_credit_override_and_options(
                &request,
                &candidate,
                level,
                MatchStage::Search,
                &lexical_credits,
                &options,
            );
            assert_ne!(search.action, MatchAction::Reject, "{level:?}: {search:?}");
            let resolved = assess_with_lexical_credit_override_and_options(
                &request,
                &resolved_candidate,
                level,
                MatchStage::Resolved,
                &lexical_credits,
                &options,
            );
            match level {
                MatchLevel::Flexible => assert_eq!(
                    resolved.action,
                    MatchAction::Accept,
                    "{level:?}: {resolved:?}"
                ),
                MatchLevel::Exact => assert_ne!(
                    resolved.action,
                    MatchAction::Accept,
                    "{level:?}: {resolved:?}"
                ),
                MatchLevel::Balanced => assert_ne!(
                    resolved.action,
                    MatchAction::Reject,
                    "{level:?}: {resolved:?}"
                ),
            }
            assert_ne!(resolved.dimensions.artists, Comparison::Conflict);
            assert_eq!(resolved.dimensions.title, Comparison::Agree);
            assert_eq!(resolved.dimensions.guests, Comparison::Agree);
            assert_eq!(resolved.dimensions.version, Comparison::Unknown);
            assert!(
                !resolved
                    .evidence
                    .as_ref()
                    .unwrap()
                    .complete_performer_credits,
                "lexical spelling evidence cannot close source credits: {resolved:?}"
            );
        }

        for wrong_guest_title in [
            "Quantic, Alice Russell - Travelling Song - feat. Another Artist",
            "Quantic, Alice Russell - Travelling Song - feat. The Combo Bárbaro & Another Artist",
        ] {
            let mut wrong_guest = resolved_candidate.clone();
            wrong_guest.title = wrong_guest_title.into();
            let rejected = assess_with_lexical_credit_override_and_options(
                &request,
                &wrong_guest,
                MatchLevel::Flexible,
                MatchStage::Resolved,
                &lexical_credits,
                &options,
            );
            assert_ne!(rejected.action, MatchAction::Accept, "{rejected:?}");
            assert_eq!(
                rejected.dimensions.guests,
                Comparison::Conflict,
                "{rejected:?}"
            );
        }

        let mut multiple_known_guests = resolved_candidate.clone();
        multiple_known_guests.title =
            "Quantic, Alice Russell - Travelling Song - feat. The Combo Bárbaro & Alice Russell"
                .into();
        let multiple_guest_result = assess_with_lexical_credit_override_and_options(
            &request,
            &multiple_known_guests,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &lexical_credits,
            &options,
        );
        assert_eq!(
            multiple_guest_result.action,
            MatchAction::Accept,
            "{multiple_guest_result:?}"
        );
        assert_eq!(multiple_guest_result.dimensions.guests, Comparison::Agree);

        let atomic_guest_request = Track {
            title: "Song".into(),
            artist: "Primary, Atomic Band & Friends".into(),
            duration_seconds: Some(180.0),
            ..Track::default()
        };
        let atomic_guest_candidate = Candidate {
            provider: "youtube".into(),
            id: "youtube:atomic-guest".into(),
            title: "Primary - Song feat. Atomic Band & Friends".into(),
            duration_seconds: Some(180.0),
            source_metadata: Some(json!({
                "provider":"youtube",
                "resolvedProviderId":"atomic-guest",
                "sourceMetadataOrigin":"ytDlpFullInfo",
                "duration":180.0,
                "artists":null,"artist":null,"album":null,"isrc":null
            })),
            ..Candidate::default()
        };
        let atomic_guest_result = assess_with_lexical_credit_override_and_options(
            &atomic_guest_request,
            &atomic_guest_candidate,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &["Primary".into(), "Atomic Band & Friends".into()],
            &options,
        );
        assert_eq!(
            atomic_guest_result.action,
            MatchAction::Accept,
            "{atomic_guest_result:?}"
        );
        assert_eq!(atomic_guest_result.dimensions.guests, Comparison::Agree);

        let mut prefix_feature = atomic_guest_candidate.clone();
        prefix_feature.title = "Primary feat. Atomic Band & Friends - Song".into();
        let prefix_guest_result = assess_with_lexical_credit_override_and_options(
            &atomic_guest_request,
            &prefix_feature,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &["Primary".into(), "Atomic Band & Friends".into()],
            &options,
        );
        assert_eq!(
            prefix_guest_result.action,
            MatchAction::Accept,
            "{prefix_guest_result:?}"
        );
        assert_eq!(prefix_guest_result.dimensions.guests, Comparison::Agree);

        let mut wrong_prefix_feature = atomic_guest_candidate;
        wrong_prefix_feature.title = "Primary feat. Unknown Guest - Song".into();
        let wrong_prefix_result = assess_with_lexical_credit_override_and_options(
            &atomic_guest_request,
            &wrong_prefix_feature,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &["Primary".into(), "Atomic Band & Friends".into()],
            &options,
        );
        assert_ne!(
            wrong_prefix_result.action,
            MatchAction::Accept,
            "{wrong_prefix_result:?}"
        );
        assert_eq!(wrong_prefix_result.dimensions.guests, Comparison::Conflict);

        let mut wrong_artist = resolved_candidate.clone();
        wrong_artist.title = "Different Artist - Travelling Song".into();
        let rejected = assess_with_lexical_credit_override_and_options(
            &request,
            &wrong_artist,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &lexical_credits,
            &options,
        );
        assert_ne!(rejected.action, MatchAction::Accept, "{rejected:?}");

        let mut wrong_version = resolved_candidate.clone();
        wrong_version.title = format!("{candidate_title} (Remix)");
        let rejected = assess_with_lexical_credit_override_and_options(
            &request,
            &wrong_version,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &lexical_credits,
            &options,
        );
        assert_ne!(rejected.action, MatchAction::Accept, "{rejected:?}");

        let mut request_with_isrc = request;
        request_with_isrc.isrc = Some("USABC2600001".into());
        let mut wrong_isrc = resolved_candidate;
        wrong_isrc.source_metadata.as_mut().unwrap()["isrc"] = json!("GBXYZ9876543");
        let rejected = assess_with_lexical_credit_override_and_options(
            &request_with_isrc,
            &wrong_isrc,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &lexical_credits,
            &options,
        );
        assert_ne!(rejected.action, MatchAction::Accept, "{rejected:?}");
        assert_eq!(rejected.dimensions.isrc, Comparison::Conflict);
    }

    #[test]
    fn caption_whole_band_name_is_atomic_before_trailing_feature_parsing() {
        let track = Track {
            title: "Song".into(),
            artist: "Band Featuring Friends".into(),
            duration_seconds: Some(180.0),
            ..Track::default()
        };
        let candidate = Candidate {
            provider: "youtube".into(),
            id: "youtube:atomic-band".into(),
            title: "Band Featuring Friends - Song".into(),
            duration_seconds: Some(180.0),
            source_metadata: Some(json!({
                "provider":"youtube",
                "resolvedProviderId":"atomic-band",
                "sourceMetadataOrigin":"ytDlpFullInfo",
                "duration":180.0,
                "artists":null,"artist":null,"album":null,"isrc":null
            })),
            ..Candidate::default()
        };
        let assessment = assess(
            &track,
            &candidate,
            MatchLevel::Flexible,
            MatchStage::Resolved,
        );
        assert_eq!(
            assessment.dimensions.artists,
            Comparison::Agree,
            "{assessment:?}"
        );
        assert_eq!(
            caption_artist_names(
                "Band Featuring Friends - Song",
                "Band Featuring Friends",
                &[],
                None
            ),
            vec!["Band Featuring Friends".to_owned()]
        );
        assert!(caption_artist_names(
            "Band - Song feat. Friends",
            "Band Featuring Friends",
            &[],
            None,
        )
        .is_empty());
        assert!(caption_artist_names(
            "Band - Song feat. Wrong Guest",
            "Band",
            &["Requested Guest".into()],
            None,
        )
        .is_empty());

        let structured = vec!["Band".to_owned(), "Friends".to_owned()];
        let grouped_caption = caption_artist_names(
            "Band & Friends - Song",
            "Band & Friends",
            &[],
            Some(&structured),
        );
        assert_eq!(expanded_credits(&grouped_caption, &structured), structured);
    }
    #[test]
    fn remixer_names_compare_accent_folded_in_version_labels() {
        // Live corpus case: the catalog spells the remixer "Tiësto", the
        // upload "Tiesto". Same edition; any other remixer still conflicts.
        let request = Track {
            provider: "musicbrainz".into(),
            title: "Somebody That I Used to Know (Tiësto remix)".into(),
            artist: "Gotye".into(),
            duration_seconds: Some(196.0),
            ..Track::default()
        };
        let upload = |caption: &str| Candidate {
            provider: "youtube".into(),
            id: "youtube:wmDmxW2DlRA".into(),
            url: "https://www.youtube.com/watch?v=wmDmxW2DlRA".into(),
            title: caption.into(),
            duration_seconds: Some(196.0),
            source_metadata: Some(json!({
                "sourceMetadataOrigin":"ytDlpFullInfo",
                "resolvedProviderId":"wmDmxW2DlRA",
                "duration":196.0
            })),
            ..Candidate::default()
        };
        let folded = assess(
            &request,
            &upload("Gotye - Somebody That I Used to Know (Tiesto Remix)"),
            MatchLevel::Balanced,
            MatchStage::Resolved,
        );
        assert_eq!(folded.dimensions.version, Comparison::Agree, "{folded:?}");
        assert_eq!(folded.action, MatchAction::Accept, "{folded:?}");
        let other = assess(
            &request,
            &upload("Gotye - Somebody That I Used to Know (Tisto Remix)"),
            MatchLevel::Balanced,
            MatchStage::Resolved,
        );
        assert_eq!(other.dimensions.version, Comparison::Conflict, "{other:?}");
        assert_ne!(other.action, MatchAction::Accept, "{other:?}");
    }
    #[test]
    fn complete_roster_orients_title_first_multi_artist_caption() {
        // Live corpus case: a six-artist Spotify request whose official clip is
        // captioned title-first, with one requested performer moved into a
        // feature credit on the title side. The uploader is a person, not the
        // requested act, so only the exact complete roster can orient it.
        let request = Track {
            provider: "spotify".into(),
            provider_id: "1az86oPGTUWVNJ78ohyJif".into(),
            title: "Totem".into(),
            artist: "Lamomali, -M-, Yamê, Fatoumata Diawara, Toumani Diabaté, Balla Diabaté".into(),
            duration_seconds: Some(179.582),
            ..Track::default()
        };
        let clip = |caption: &str, duration: f64| Candidate {
            provider: "youtube".into(),
            id: "youtube:dSlwtafVCek".into(),
            url: "https://www.youtube.com/watch?v=dSlwtafVCek".into(),
            title: caption.into(),
            uploader: Some("-M- Matthieu Chedid".into()),
            duration_seconds: Some(duration),
            source_metadata: Some(json!({
                "sourceMetadataOrigin":"ytDlpFullInfo",
                "resolvedProviderId":"dSlwtafVCek",
                "track":caption,
                "catalogTitle":caption,
                "duration":duration
            })),
            ..Candidate::default()
        };
        let full = "TOTEM Feat. Yamê - Lamomali, -M-, Fatoumata Diawara, Toumani Diabaté, Balla Diabaté [Clip officiel]";
        let oriented = assess(
            &request,
            &clip(full, 188.0),
            MatchLevel::Flexible,
            MatchStage::Resolved,
        );
        assert_eq!(
            oriented.dimensions.artists,
            Comparison::Agree,
            "{oriented:?}"
        );
        assert_eq!(oriented.action, MatchAction::Accept, "{oriented:?}");
        // Strict keeps its runtime rule: an 8 s longer video is not verified.
        let strict = assess(
            &request,
            &clip(full, 188.0),
            MatchLevel::Balanced,
            MatchStage::Resolved,
        );
        assert_ne!(strict.action, MatchAction::Accept, "{strict:?}");
        // A roster missing one requested performer, or naming an extra one,
        // does not corroborate the orientation.
        for caption in [
            "TOTEM - Lamomali, -M-, Fatoumata Diawara, Toumani Diabaté, Balla Diabaté",
            "TOTEM Feat. Yamê - Lamomali, -M-, Fatoumata Diawara, Toumani Diabaté, Balla Diabaté, Oxmo Puccino",
        ] {
            let assessment =
                assess(&request, &clip(caption, 180.0), MatchLevel::Flexible, MatchStage::Resolved);
            assert_ne!(assessment.dimensions.artists, Comparison::Agree, "{caption}: {assessment:?}");
            assert_ne!(assessment.action, MatchAction::Accept, "{caption}: {assessment:?}");
        }
        // A live caption by the same full roster stays a different version.
        let live = assess(
            &request,
            &clip("TOTEM (Live 2025) Feat. Yamê - Lamomali, -M-, Fatoumata Diawara, Toumani Diabaté, Balla Diabaté", 187.0),
            MatchLevel::Flexible,
            MatchStage::Resolved,
        );
        assert_ne!(live.action, MatchAction::Accept, "{live:?}");
    }
    #[test]
    fn flexible_title_first_caption_requires_independent_artist_evidence() {
        let track = Track {
            title: "Águas de Março".into(),
            artist: "João Gilberto".into(),
            duration_seconds: Some(323.657),
            ..Track::default()
        };
        let caption = "ÁGUAS DE MARÇO - JOÃO GILBERTO";
        let candidate = Candidate {
            provider: "youtube".into(),
            id: "youtube:obOXDLFJV_A".into(),
            title: caption.into(),
            uploader: Some("Augusto Nomberto".into()),
            duration_seconds: Some(324.0),
            source_metadata: Some(json!({
                "sourceMetadataOrigin": "ytDlpFullInfo",
                "resolvedProviderId": "obOXDLFJV_A",
                "track": caption,
                "catalogTitle": caption,
                "artists": []
            })),
            ..Candidate::default()
        };
        for (stage, expected) in [
            (MatchStage::Search, MatchAction::Inspect),
            (MatchStage::Resolved, MatchAction::Enrich),
        ] {
            let result = assess(&track, &candidate, MatchLevel::Flexible, stage);
            assert_eq!(result.dimensions.title, Comparison::Agree, "{result:?}");
            assert_eq!(result.dimensions.artists, Comparison::Unknown, "{result:?}");
            assert_eq!(result.action, expected, "{result:?}");
        }
        let mut wrong_artist = candidate;
        wrong_artist.source_metadata.as_mut().unwrap()["artists"] = json!(["Antônio Carlos Jobim"]);
        let result = assess(
            &track,
            &wrong_artist,
            MatchLevel::Flexible,
            MatchStage::Resolved,
        );
        assert_eq!(result.action, MatchAction::Reject, "{result:?}");
    }

    #[test]
    fn uploader_corroborated_caption_orientation_is_request_scoped_and_keeps_identity_guards() {
        macro_rules! assert_assessment_action {
            ($assessment:expr, $expected:expr) => {{
                let assessment = $assessment;
                assert_eq!(assessment.action, $expected, "{assessment:?}");
            }};
        }
        assert!(
            uploader_matches_request_artist("Earth, Wind & Fire Official", "Earth, Wind & Fire"),
            "ampersand punctuation should normalize consistently"
        );
        assert!(
            uploader_matches_request_artist("Earth, Wind and Fire Official", "Earth, Wind & Fire"),
            "and/ampersand spelling should identify the same atomic act"
        );
        assert!(
            !uploader_matches_request_artist("Different Artist Official", "Earth, Wind & Fire"),
            "unrelated uploader must not corroborate the request"
        );
        let request = Track {
            provider: "spotify".into(),
            provider_id: "6wu6sIm3bL3KKRVXfNoaAl".into(),
            title: "Ámame".into(),
            artist: "Maryto y su Salsón".into(),
            duration_seconds: Some(237.257),
            ..Track::default()
        };
        let caption = "Amame - Maryto y su Salson";
        let official = "Maryto y su Salson Oficial";
        let reversed = Candidate {
            provider: "youtube".into(),
            id: "youtube:StdOHMvDlas".into(),
            url: "https://www.youtube.com/watch?v=StdOHMvDlas".into(),
            title: caption.into(),
            uploader: Some(official.into()),
            duration_seconds: Some(240.0),
            source_metadata: Some(json!({
                "sourceMetadataOrigin":"ytDlpCandidateMetadata",
                "resolvedProviderId":"StdOHMvDlas",
                "track":caption,
                "catalogTitle":caption,
                "duration":240.0
            })),
            ..Candidate::default()
        };
        let raw_candidate = reversed.clone();
        let search_assessment = assess(&request, &reversed, MatchLevel::Exact, MatchStage::Search);
        assert_eq!(
            search_assessment.action,
            MatchAction::Inspect,
            "{search_assessment:?}"
        );
        assert_eq!(
            search_assessment.dimensions.title,
            Comparison::Agree,
            "{search_assessment:?}"
        );
        // The flat search row has no channel badge: the accent-folded
        // caption credit keeps it inspectable but is not artist agreement.
        assert_eq!(
            search_assessment.dimensions.artists,
            Comparison::Unknown,
            "{search_assessment:?}"
        );
        // The user-visible search row is the same occurrence after its
        // caption parser emits the reversed title/artist fields.
        let mut parsed_search_row = reversed.clone();
        parsed_search_row.title = "Maryto y su Salson".into();
        parsed_search_row.source_metadata.as_mut().unwrap()["artist"] = json!("Amame");
        assert_assessment_action!(
            assess(
                &request,
                &parsed_search_row,
                MatchLevel::Exact,
                MatchStage::Search
            ),
            MatchAction::Inspect
        );
        assert_assessment_action!(
            assess(
                &request,
                &parsed_search_row,
                MatchLevel::Exact,
                MatchStage::Resolved
            ),
            MatchAction::Enrich
        );
        let assessment = assess(&request, &reversed, MatchLevel::Exact, MatchStage::Resolved);
        assert_ne!(assessment.action, MatchAction::Accept, "{assessment:?}");
        assert_eq!(
            assessment.dimensions.title,
            Comparison::Agree,
            "{assessment:?}"
        );
        assert_eq!(
            assessment.dimensions.artists,
            Comparison::Unknown,
            "{assessment:?}"
        );
        assert_eq!(
            assessment.dimensions.runtime,
            Comparison::Agree,
            "{assessment:?}"
        );
        assert_eq!(
            assessment.dimensions.version,
            Comparison::Unknown,
            "{assessment:?}"
        );
        assert_eq!(
            reversed.source_metadata, raw_candidate.source_metadata,
            "raw candidate metadata must remain request-independent: left={:?}, right={:?}",
            reversed.source_metadata, raw_candidate.source_metadata
        );
        let mut resolved = reversed.clone();
        resolved.source_metadata.as_mut().unwrap()["sourceMetadataOrigin"] = json!("ytDlpFullInfo");
        resolved.source_metadata.as_mut().unwrap()["provider"] = json!("youtube");
        // A self-named "Oficial" channel is a display name, not proof: no
        // level accepts the accent-folded credit from it.
        for level in [
            MatchLevel::Exact,
            MatchLevel::Balanced,
            MatchLevel::Flexible,
        ] {
            let assessment = assess(&request, &resolved, level, MatchStage::Resolved);
            assert_ne!(
                assessment.action,
                MatchAction::Accept,
                "{level:?} {assessment:?}"
            );
        }
        // The verified-channel badge is the artist's channel signal for
        // Strict and Flexible; Exact never takes channel evidence.
        let mut verified = resolved.clone();
        verified.source_metadata.as_mut().unwrap()["channelIsVerified"] = json!(true);
        for level in [MatchLevel::Balanced, MatchLevel::Flexible] {
            let assessment = assess(&request, &verified, level, MatchStage::Resolved);
            assert_eq!(
                assessment.action,
                MatchAction::Accept,
                "{level:?} {assessment:?}"
            );
        }
        let assessment = assess(&request, &verified, MatchLevel::Exact, MatchStage::Resolved);
        assert_ne!(assessment.action, MatchAction::Accept, "{assessment:?}");

        // This reproduces the live candidate metadata, which has an empty
        // credit list and no singular parsed artist field. Empty provider
        // arrays are absence and still permit the corroborated title caption.
        let mut empty_credits = reversed.clone();
        empty_credits.source_metadata.as_mut().unwrap()["artists"] = json!([]);
        let empty_credit_search = assess(
            &request,
            &empty_credits,
            MatchLevel::Exact,
            MatchStage::Search,
        );
        assert_eq!(
            empty_credit_search.action,
            MatchAction::Inspect,
            "{empty_credit_search:?}"
        );
        assert_eq!(
            empty_credit_search.dimensions.artists,
            Comparison::Unknown,
            "{empty_credit_search:?}"
        );
        let mut empty_credits_resolved = empty_credits.clone();
        empty_credits_resolved.source_metadata.as_mut().unwrap()["sourceMetadataOrigin"] =
            json!("ytDlpFullInfo");
        empty_credits_resolved.source_metadata.as_mut().unwrap()["provider"] = json!("youtube");
        empty_credits_resolved.source_metadata.as_mut().unwrap()["channelIsVerified"] = json!(true);
        assert_assessment_action!(
            assess(
                &request,
                &empty_credits_resolved,
                MatchLevel::Balanced,
                MatchStage::Resolved
            ),
            MatchAction::Accept
        );
        assert_ne!(
            assess(
                &request,
                &empty_credits_resolved,
                MatchLevel::Exact,
                MatchStage::Resolved
            )
            .action,
            MatchAction::Accept
        );

        let mut parsed_artist = reversed.clone();
        parsed_artist.source_metadata.as_mut().unwrap()["artist"] = json!("Amame");
        parsed_artist.source_metadata.as_mut().unwrap()["sourceMetadataOrigin"] =
            json!("ytDlpFullInfo");
        parsed_artist.source_metadata.as_mut().unwrap()["provider"] = json!("youtube");
        parsed_artist.source_metadata.as_mut().unwrap()["channelIsVerified"] = json!(true);
        assert_assessment_action!(
            assess(
                &request,
                &parsed_artist,
                MatchLevel::Balanced,
                MatchStage::Resolved
            ),
            MatchAction::Accept
        );

        // Malformed arrays and contradictory structured artist data stay
        // authoritative blockers, even if the caption and uploader agree.
        let mut malformed_artists = reversed.clone();
        malformed_artists.source_metadata.as_mut().unwrap()["sourceMetadataOrigin"] =
            json!("ytDlpFullInfo");
        malformed_artists.source_metadata.as_mut().unwrap()["artists"] = json!("Amame");
        let malformed_assessment = assess(
            &request,
            &malformed_artists,
            MatchLevel::Exact,
            MatchStage::Resolved,
        );
        assert_ne!(
            malformed_assessment.action,
            MatchAction::Accept,
            "{malformed_assessment:?}"
        );
        let mut contradictory_artists = reversed.clone();
        contradictory_artists.source_metadata.as_mut().unwrap()["sourceMetadataOrigin"] =
            json!("ytDlpFullInfo");
        contradictory_artists.source_metadata.as_mut().unwrap()["artists"] =
            json!(["Different Artist"]);
        assert_assessment_action!(
            assess(
                &request,
                &contradictory_artists,
                MatchLevel::Exact,
                MatchStage::Resolved
            ),
            MatchAction::Reject
        );

        // The same title in normal artist-first orientation still matches from
        // independent provider artist metadata without invoking the alternate.
        let normal = Candidate {
            provider: "youtube".into(),
            id: "youtube:NormalCap01".into(),
            url: "https://www.youtube.com/watch?v=NormalCap01".into(),
            title: "Ámame".into(),
            source_metadata: Some(json!({
                "sourceMetadataOrigin":"ytDlpFullInfo",
                "resolvedProviderId":"NormalCap01",
                "track":"Maryto y su Salson - Ámame",
                "catalogTitle":"Ámame",
                "artistNames":["Maryto y su Salsón"],
                "duration":240.0
            })),
            duration_seconds: Some(240.0),
            ..Candidate::default()
        };
        assert_assessment_action!(
            assess(
                &request,
                &normal,
                MatchLevel::Balanced,
                MatchStage::Resolved
            ),
            MatchAction::Accept
        );

        // The right-hand caption and uploader must both corroborate the
        // requested artist. A different uploader does not orient the caption.
        let mut wrong_uploader = reversed.clone();
        wrong_uploader.uploader = Some("Different Artist Official".into());
        wrong_uploader.source_metadata.as_mut().unwrap()["uploader"] =
            json!("Different Artist Official");
        wrong_uploader.source_metadata.as_mut().unwrap()["sourceMetadataOrigin"] =
            json!("ytDlpFullInfo");
        assert_assessment_action!(
            assess(
                &request,
                &wrong_uploader,
                MatchLevel::Balanced,
                MatchStage::Resolved
            ),
            MatchAction::Reject
        );
        assert_assessment_action!(
            assess(
                &request,
                &wrong_uploader,
                MatchLevel::Balanced,
                MatchStage::Search
            ),
            MatchAction::Reject
        );
        let wrong_artist_request = Track {
            artist: "Different Artist".into(),
            ..request.clone()
        };
        assert_assessment_action!(
            assess(
                &wrong_artist_request,
                &resolved,
                MatchLevel::Balanced,
                MatchStage::Resolved
            ),
            MatchAction::Reject
        );

        let wrong_version_request = Track {
            version: Some("Radio Edit".into()),
            ..request.clone()
        };
        let live_caption = "Amame (Live) - Maryto y su Salson";
        let wrong_version = Candidate {
            provider: "youtube".into(),
            id: "youtube:LiveVers001".into(),
            url: "https://www.youtube.com/watch?v=LiveVers001".into(),
            title: "Maryto y su Salson (Live)".into(),
            source_metadata: Some(json!({
                "sourceMetadataOrigin":"ytDlpFullInfo",
                "resolvedProviderId":"LiveVers001",
                "track":live_caption,
                "catalogTitle":live_caption,
                "duration":240.0,
                "uploader":official
            })),
            uploader: Some(official.into()),
            duration_seconds: Some(240.0),
            ..Candidate::default()
        };
        let wrong_version_assessment = assess(
            &wrong_version_request,
            &wrong_version,
            MatchLevel::Balanced,
            MatchStage::Resolved,
        );
        assert_eq!(
            wrong_version_assessment.dimensions.version,
            Comparison::Conflict,
            "{wrong_version_assessment:?}"
        );
        assert_eq!(
            wrong_version_assessment.action,
            MatchAction::Reject,
            "{wrong_version_assessment:?}"
        );
        assert_assessment_action!(
            assess(
                &wrong_version_request,
                &wrong_version,
                MatchLevel::Balanced,
                MatchStage::Search
            ),
            MatchAction::Reject
        );

        // Whole band names remain atomic, and ordinary internal dashes remain
        // part of the requested title when the reversed caption is corroborated.
        let band_request = Track {
            title: "September - At Dawn".into(),
            artist: "Earth, Wind & Fire".into(),
            duration_seconds: Some(210.0),
            provenance: json!({
                "artistCredits":[{
                    "name":"Earth, Wind & Fire",
                    "role":"artist credit"
                }]
            }),
            ..Track::default()
        };
        let band_caption = "September - At Dawn - Earth, Wind & Fire";
        let band_search = Candidate {
            provider: "youtube".into(),
            id: "youtube:BandDash001".into(),
            url: "https://www.youtube.com/watch?v=BandDash001".into(),
            title: band_caption.into(),
            uploader: Some("Earth, Wind & Fire Official".into()),
            duration_seconds: Some(210.0),
            source_metadata: Some(json!({
                "sourceMetadataOrigin":"ytDlpCandidateMetadata",
                "resolvedProviderId":"BandDash001",
                "track":band_caption,
                "catalogTitle":band_caption,
                "duration":210.0,
                "uploader":"Earth, Wind & Fire Official"
            })),
            ..Candidate::default()
        };
        let band_search_assessment = assess(
            &band_request,
            &band_search,
            MatchLevel::Exact,
            MatchStage::Search,
        );
        assert_eq!(
            band_search_assessment.action,
            MatchAction::Inspect,
            "{band_search_assessment:?}"
        );
        let band_provisional_assessment = assess(
            &band_request,
            &band_search,
            MatchLevel::Exact,
            MatchStage::Resolved,
        );
        assert_eq!(
            band_provisional_assessment.action,
            MatchAction::Enrich,
            "{band_provisional_assessment:?}"
        );
        let mut band = band_search.clone();
        band.source_metadata.as_mut().unwrap()["sourceMetadataOrigin"] = json!("ytDlpFullInfo");
        let band_assessment = assess(
            &band_request,
            &band,
            MatchLevel::Exact,
            MatchStage::Resolved,
        );
        assert_eq!(
            band_assessment.dimensions.title,
            Comparison::Agree,
            "{band_assessment:?}"
        );
        assert_eq!(
            band_assessment.dimensions.artists,
            Comparison::Agree,
            "{band_assessment:?}"
        );
        assert_eq!(
            band_assessment.action,
            MatchAction::Accept,
            "{band_assessment:?}"
        );

        // The result-row parser can expose the right-hand band as its title
        // and the left-hand song as its artist. Fresh, source-bound caption
        // fields still recover the intended orientation without splitting
        // the structured atomic band credit.
        let mut parsed_band_row = band.clone();
        parsed_band_row.title = "Earth, Wind & Fire".into();
        parsed_band_row.source_metadata.as_mut().unwrap()["artist"] = json!("September - At Dawn");
        assert_assessment_action!(
            assess(
                &band_request,
                &parsed_band_row,
                MatchLevel::Exact,
                MatchStage::Resolved
            ),
            MatchAction::Accept
        );

        let mut wrong_band_uploader = parsed_band_row.clone();
        wrong_band_uploader.uploader = Some("Different Artist Official".into());
        wrong_band_uploader.source_metadata.as_mut().unwrap()["uploader"] =
            json!("Different Artist Official");
        assert_assessment_action!(
            assess(
                &band_request,
                &wrong_band_uploader,
                MatchLevel::Exact,
                MatchStage::Resolved
            ),
            MatchAction::Reject
        );

        let mut wrong_band_recording = band.clone();
        let other_caption = "Another Song - Earth, Wind & Fire";
        wrong_band_recording.title = other_caption.into();
        wrong_band_recording.source_metadata.as_mut().unwrap()["track"] = json!(other_caption);
        wrong_band_recording.source_metadata.as_mut().unwrap()["catalogTitle"] =
            json!(other_caption);
        assert_assessment_action!(
            assess(
                &band_request,
                &wrong_band_recording,
                MatchLevel::Exact,
                MatchStage::Resolved
            ),
            MatchAction::Reject
        );
    }

    #[test]
    fn spanish_official_audio_full_caption_supplies_source_bound_credit_completeness() {
        let track = Track {
            provider: "radio_song".into(),
            title: "Cumbia Sobre El Río".into(),
            artist: "Celso Piña y Su Ronda Bogotá".into(),
            isrc: Some("QZDQH1814866".into()),
            ..Track::default()
        };
        let title = "Celso Piña Y Su Ronda Bogotá - Cumbia Sobre El Río (Audio Oficial)";
        let original = Candidate {
            provider: "youtube".into(),
            id: "youtube:1guXeejD3G4".into(),
            title: title.into(),
            uploader: Some("Dame Regional".into()),
            duration_seconds: Some(191.0),
            source_metadata: Some(
                json!({"provider":"youtube", "sourceMetadataOrigin":"ytDlpFullInfo", "resolvedProviderId":"1guXeejD3G4", "extractor":true, "catalogTitle":title, "track":title, "duration":191.0}),
            ),
            ..Candidate::default()
        };
        let evaluate = |candidate: &Candidate| {
            assess(
                &track,
                candidate,
                MatchLevel::Balanced,
                MatchStage::Resolved,
            )
        };
        let observed = evaluate(&original);
        assert_eq!(observed.dimensions.title, Comparison::Agree);
        assert_eq!(observed.dimensions.artists, Comparison::Agree);
        assert_eq!(observed.action, MatchAction::Accept);
        assert!(
            observed
                .evidence
                .as_ref()
                .unwrap()
                .complete_performer_credits
        );
        assert!(!observed
            .reasons
            .contains(&MatchReason::UnresolvedAnnotation));
        let mut complete = original.clone();
        complete.source_metadata.as_mut().unwrap()["artists"] = json!([track.artist]);
        complete.source_metadata.as_mut().unwrap()["artistCount"] = json!(1);
        complete.source_metadata.as_mut().unwrap()["performerCreditsComplete"] = json!(true);
        assert_eq!(evaluate(&complete).action, MatchAction::Accept);
        let with_title = |value: &str| {
            let mut candidate = complete.clone();
            candidate.title = value.into();
            candidate.source_metadata.as_mut().unwrap()["track"] = json!(value);
            candidate.source_metadata.as_mut().unwrap()["catalogTitle"] = json!(value);
            candidate
        };
        assert_eq!(
            evaluate(&with_title(
                &title.replace("Audio Oficial", "Official Audio")
            ))
            .action,
            MatchAction::Accept
        );
        for suffix in [
            "(Audio Oficial) (Live)",
            "(Audio Oficial Remix)",
            "(Audio Oficial) (Unknown Label)",
            "(Audio Oficial) (Club Remix)",
        ] {
            assert_ne!(
                evaluate(&with_title(&title.replace("(Audio Oficial)", suffix))).action,
                MatchAction::Accept,
                "{suffix}"
            );
        }
        let mut wrong_artist =
            with_title(&title.replace("Celso Piña Y Su Ronda Bogotá", "Different Artist"));
        wrong_artist.source_metadata.as_mut().unwrap()["artists"] = json!(["Different Artist"]);
        assert_ne!(evaluate(&wrong_artist).action, MatchAction::Accept);
        let mut wrong_isrc = complete;
        wrong_isrc.source_metadata.as_mut().unwrap()["isrc"] = json!("USRC17607839");
        assert_ne!(evaluate(&wrong_isrc).action, MatchAction::Accept);
    }

    #[test]
    fn manual_artist_supersedes_stale_provider_credits_without_weakening_identity() {
        let requested = Track {
            artist: "New Artist".into(),
            title: "Song".into(),
            duration_seconds: Some(200.0),
            provenance: json!({"manualFields":{"artist":true},"catalog":{"provider":"spotify","verified":true,"artists":[{"name":"Old Artist"}],"artistCount":1}}),
            ..Track::default()
        };
        let candidate = Candidate {
            provider: "youtube".into(),
            title: "New Artist - Song".into(),
            duration_seconds: Some(200.0),
            ..Candidate::default()
        };
        let result = assess(
            &requested,
            &candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
        );
        assert_eq!(result.action, MatchAction::Accept, "{result:?}");
        for title in [
            "Old Artist - Song",
            "Different Artist - Song",
            "New Artist - Song (Live)",
            "New Artist - Song (Other Remix)",
            "New Artist - Other Song",
        ] {
            let other = Candidate {
                title: title.into(),
                ..candidate.clone()
            };
            assert_ne!(
                assess(
                    &requested,
                    &other,
                    MatchLevel::Balanced,
                    MatchStage::Resolved
                )
                .action,
                MatchAction::Accept,
                "{title}"
            );
        }
        let mut atomic = requested.clone();
        atomic.artist = "Earth, Wind & Fire".into();
        assert_eq!(
            structured_primary_credits(&atomic, &atomic.artist),
            vec!["Earth, Wind & Fire"]
        );
        atomic.provenance["manualFields"]["artistCredits"] = json!(true);
        atomic.provenance["artistCredits"] = json!([{"name":"Earth, Wind & Fire","role":"artist"}]);
        assert_eq!(
            structured_primary_credits(&atomic, &atomic.artist),
            vec!["Earth, Wind & Fire"]
        );
    }

    #[test]
    fn youtube_caption_parses_featured_artist_from_artist_prefix() {
        let expected = vec![
            "Nipsey Hussle".to_owned(),
            "Bino Rideaux".to_owned(),
            "James Fauntleroy".to_owned(),
        ];
        let caption = "Nipsey Hussle and Bino Rideaux (feat. James Fauntleroy) - Sacrifices (Official Music Video)";
        assert_eq!(
            caption_artist_names(
                caption,
                "Nipsey Hussle and Bino Rideaux",
                &[],
                Some(&expected)
            ),
            expected
        );

        // A suffix credit does not authorize a similarly spelled, unverified
        // request alias such as a legal suffix; alias evidence is handled by
        // its own verified profile path.
        let different_request = vec![
            "Nipsey Hussle".to_owned(),
            "Bino Rideaux".to_owned(),
            "James Fauntleroy II".to_owned(),
        ];
        assert!(caption_artist_names(
            caption,
            "Nipsey Hussle and Bino Rideaux",
            &[],
            Some(&different_request),
        )
        .is_empty());
    }

    fn track() -> Track {
        Track {
            artist: "Main Artist".into(),
            title: "Song".into(),
            duration_seconds: Some(200.),
            isrc: Some("USABC2600001".into()),
            ..Track::default()
        }
    }
    fn cand() -> Candidate {
        Candidate {
            provider: "catalog".into(),
            title: "Song".into(),
            duration_seconds: Some(200.),
            source_metadata: Some(
                json!({"catalogTitle":"Song","artists":["Main Artist"],"artistCount":1,"isrc":"USABC2600001","verified":true}),
            ),
            ..Candidate::default()
        }
    }

    #[test]
    fn named_remix_dash_title_matches_caption_with_catalog_remixer_credit() {
        let mut request = Track {
            artist: "Bomba Estéreo, Tainy".into(),
            title: "To My Love - Tainy Remix".into(),
            duration_seconds: Some(251.0),
            ..Track::default()
        };
        let candidate = Candidate {
            provider: "youtube".into(),
            title: "Bomba Estéreo - To My Love (Tainy Remix)".into(),
            duration_seconds: Some(252.0),
            ..Candidate::default()
        };
        for structured in [false, true] {
            if structured {
                request.provenance = json!({"artistCredits":[
                    {"name":"Bomba Estéreo","role":"artist"},
                    {"name":"Tainy","role":"artist"}
                ]});
            }
            let result = assess(
                &request,
                &candidate,
                MatchLevel::Balanced,
                MatchStage::Search,
            );
            assert!(
                matches!(result.action, MatchAction::Accept | MatchAction::Inspect),
                "{result:?}"
            );
            assert_eq!(result.dimensions.title, Comparison::Agree, "{result:?}");
            assert_eq!(result.dimensions.version, Comparison::Agree, "{result:?}");
            assert_eq!(result.dimensions.artists, Comparison::Agree, "{result:?}");
            let audio = Candidate {
                title: "Bomba Estéreo - To My Love (Tainy Remix)[Audio]".into(),
                duration_seconds: Some(254.0),
                ..candidate.clone()
            };
            let result = assess(&request, &audio, MatchLevel::Balanced, MatchStage::Search);
            assert!(
                matches!(result.action, MatchAction::Accept | MatchAction::Inspect),
                "{result:?}"
            );
            for suffix in ["Other Remix", "Live", "Cover"] {
                let other = Candidate {
                    title: format!("Bomba Estéreo - To My Love ({suffix})"),
                    ..candidate.clone()
                };
                let result = assess(&request, &other, MatchLevel::Balanced, MatchStage::Search);
                assert_ne!(result.action, MatchAction::Accept, "{suffix}: {result:?}");
            }
        }
    }

    #[test]
    fn fresh_extended_remix_caption_can_disambiguate_legacy_chart_remixers() {
        let provider_id = "29216617";
        let source_url = "https://www.beatport.com/track/mundian-to-bach-ke/29216617";
        let artist = "Panjabi MC, Dario Nunez, Juany Bravo";
        let title = "Mundian To Bach Ke";
        let version = "Dario Nunez & Juany Bravo Extended Remix";
        let track = Track {
            id: format!("beatport:{provider_id}"),
            provider: "beatport".into(),
            provider_id: provider_id.into(),
            source_url: source_url.into(),
            artist: artist.into(),
            title: title.into(),
            version: Some(version.into()),
            duration_seconds: Some(277.097),
            provenance: json!({
                "sourceKind": "chart",
                "captureProvider": "beatport",
                "rawCaptures": [{
                    "providerId": provider_id,
                    "sourceUrl": source_url,
                    "title": title,
                    "artist": artist,
                    "version": version,
                    "durationSeconds": null
                }]
            }),
            ..Track::default()
        };
        let caption = format!("Panjabi MC - {title} ({version})");
        let candidate = Candidate {
            id: "youtube:1zL_Xrw2bJM".into(),
            provider: "youtube".into(),
            title: caption.clone(),
            uploader: Some("kobbertron69".into()),
            duration_seconds: Some(277.0),
            source_metadata: Some(json!({
                "provider": "youtube",
                "sourceMetadataOrigin": "ytDlpFullInfo",
                "resolvedProviderId": "1zL_Xrw2bJM",
                "duration": 277.0
            })),
            ..Candidate::default()
        };
        let evaluate = |track: &Track, candidate: &Candidate| {
            assess(track, candidate, MatchLevel::Balanced, MatchStage::Resolved)
        };
        let accepted = evaluate(&track, &candidate);
        assert_eq!(accepted.action, MatchAction::Accept, "{accepted:?}");

        for wrong_caption in [
            caption.replace("Panjabi MC", "Another Performer"),
            caption.replace("Panjabi MC", "Panjabi MC feat. Unexpected Guest"),
            caption.replace(version, "Dario Nunez & Juany Bravo Remix"),
            caption.replace(version, "Dario Nunez Extended Remix"),
            caption.replace(version, "Dario Nunez & Juany Bravo & Other Extended Remix"),
            caption.replace(" & ", " "),
        ] {
            let mut wrong = candidate.clone();
            wrong.title = wrong_caption;
            assert_ne!(
                evaluate(&track, &wrong).action,
                MatchAction::Accept,
                "{}",
                wrong.title
            );
        }
        for (field, value) in [
            ("sourceMetadataOrigin", json!("ytDlpCandidateMetadata")),
            ("resolvedProviderId", json!("different")),
            ("provider", json!("soundcloud")),
            ("identityMetadataUncertain", json!(true)),
            ("artists", json!(["Another Performer"])),
        ] {
            let mut wrong = candidate.clone();
            wrong.source_metadata.as_mut().unwrap()[field] = value;
            assert_ne!(
                evaluate(&track, &wrong).action,
                MatchAction::Accept,
                "{field}"
            );
        }
        for duration in [148.0, 280.0] {
            let mut wrong = candidate.clone();
            wrong.duration_seconds = Some(duration);
            wrong.source_metadata.as_mut().unwrap()["duration"] = json!(duration);
            assert_ne!(
                evaluate(&track, &wrong).action,
                MatchAction::Accept,
                "{duration}"
            );
        }
        let mut edited = track.clone();
        edited.provenance["manualFields"] = json!({"artist": true});
        assert_ne!(evaluate(&edited, &candidate).action, MatchAction::Accept);

        let mut conflicting_capture = track.clone();
        let mut second = track.provenance["rawCaptures"][0].clone();
        second["artist"] = json!("Panjabi MC, Dario Nunez, Juany Bravo, Other");
        conflicting_capture.provenance["rawCaptures"]
            .as_array_mut()
            .unwrap()
            .push(second);
        assert_ne!(
            evaluate(&conflicting_capture, &candidate).action,
            MatchAction::Accept
        );

        let mut explicit_performers = track.clone();
        explicit_performers.provenance["artistCredits"] = json!([
            {"name":"Panjabi MC","role":"artist"},
            {"name":"Dario Nunez","role":"artist"},
            {"name":"Juany Bravo","role":"artist"}
        ]);
        assert_ne!(
            evaluate(&explicit_performers, &candidate).action,
            MatchAction::Accept
        );
    }

    #[test]
    fn spotify_numbered_remix_keeps_edition_and_matches_the_named_remixer_role() {
        let request = Track {
            provider: "spotify".into(),
            artist: "Danidane, MAAURA, Ape Drums".into(),
            title: "Like Dat - Ape Drums Remix 2.0".into(),
            duration_seconds: Some(293.0),
            ..Track::default()
        };
        for (label, expected) in [
            ("Ape Drums Remix 2.0", Comparison::Agree),
            ("Ape Drums Remix 2.1", Comparison::Conflict),
            ("Ape Drums Remix", Comparison::Conflict),
            ("Ape Drums Remix 2.0 Extended", Comparison::Conflict),
        ] {
            let title = format!("Like Dat ({label})");
            let candidate = Candidate {
                id: "youtube:UT4KozFa7KY".into(),
                provider: "youtube".into(),
                title: title.clone(),
                uploader: Some("Danidane - Topic".into()),
                duration_seconds: Some(293.0),
                source_metadata: Some(json!({
                    "sourceMetadataOrigin":"ytDlpFullInfo","extractor":true,
                    "resolvedProviderId":"UT4KozFa7KY","catalogTitle":title,"track":title,
                    "artists":["Danidane","MAAURA"],"artistCount":2,"duration":293
                })),
                ..Candidate::default()
            };
            let result = assess(
                &request,
                &candidate,
                MatchLevel::Balanced,
                MatchStage::Resolved,
            );
            assert_eq!(result.dimensions.version, expected, "{result:?}");
            assert_eq!(
                result.action == MatchAction::Accept,
                expected == Comparison::Agree,
                "{result:?}"
            );
        }
    }

    #[test]
    fn spotify_group_caption_counts_named_members_and_guest_on_verified_channel() {
        let request = Track {
            provider: "spotify".into(),
            artist: "Rampa, Adam Port, &ME, chuala, Keinemusik".into(),
            title: "Say What".into(),
            duration_seconds: Some(182.0),
            ..Track::default()
        };
        let official = "Keinemusik (Rampa, &ME, Adam Port) - Say What (feat. Chuala)";
        for (title, channel, bound, verified, accepted) in [
            (official, "keinemusik", "1EVeFp-oKZg", true, true),
            (official, "HouseDistrict", "1EVeFp-oKZg", true, false),
            (official, "keinemusik", "1EVeFp-oKZg", false, false),
            (official, "keinemusik", "oLlIA4hLUUw", true, false),
            (
                "Keinemusik (Rampa, &ME) - Say What (feat. Chuala)",
                "keinemusik",
                "1EVeFp-oKZg",
                true,
                false,
            ),
            (
                "Keinemusik (Rampa, &ME, Adam Port) - Say What (feat. Other Guest)",
                "keinemusik",
                "1EVeFp-oKZg",
                true,
                false,
            ),
        ] {
            let candidate = Candidate {
                id: "youtube:1EVeFp-oKZg".into(),
                provider: "youtube".into(),
                title: title.into(),
                uploader: Some(channel.into()),
                duration_seconds: Some(182.0),
                source_metadata: Some(json!({
                    "provider":"youtube","sourceMetadataOrigin":"ytDlpFullInfo",
                    "channel":channel,"channelIsVerified":verified,
                    "resolvedProviderId":bound,"duration":182
                })),
                ..Candidate::default()
            };
            let result = assess(
                &request,
                &candidate,
                MatchLevel::Balanced,
                MatchStage::Resolved,
            );
            assert_eq!(result.action == MatchAction::Accept, accepted, "{result:?}");
        }
    }

    #[test]
    fn dashed_remix_with_full_vocal_qualifier_matches_parenthesized_release() {
        let mut request = Track {
            artist: "Gregory Porter, Claptone".into(),
            title: "Liquid Spirit - Claptone Remix / Full Vocal Version".into(),
            duration_seconds: Some(164.0),
            ..Track::default()
        };
        let title = "Liquid Spirit (Claptone Remix / Full Vocal Version)";
        let source = Candidate {
            provider: "youtube".into(),
            title: title.into(),
            duration_seconds: Some(165.0),
            source_metadata: Some(json!({
                "sourceMetadataOrigin":"ytDlpFullInfo",
                "track":title,
                "artists":["Gregory Porter"],
                "artistCount":1
            })),
            ..Candidate::default()
        };
        for credits in [
            Value::Null,
            json!({"artistCredits": [
                {"name":"Gregory Porter","role":"artist"},
                {"name":"Claptone","role":"artist"}
            ]}),
        ] {
            request.provenance = credits;
            let result = assess(
                &request,
                &source,
                MatchLevel::Flexible,
                MatchStage::Resolved,
            );
            assert_eq!(result.dimensions.title, Comparison::Agree, "{result:?}");
            assert_eq!(result.dimensions.version, Comparison::Agree, "{result:?}");
            assert_eq!(result.action, MatchAction::Accept, "{result:?}");
        }

        let different_title = "Liquid Spirit (Claptone Remix)";
        let mut different = source;
        different.title = different_title.into();
        different.source_metadata.as_mut().unwrap()["track"] = json!(different_title);
        let result = assess(
            &request,
            &different,
            MatchLevel::Flexible,
            MatchStage::Resolved,
        );
        assert_eq!(
            result.dimensions.version,
            Comparison::Conflict,
            "{result:?}"
        );
        assert_eq!(result.action, MatchAction::Reject, "{result:?}");
    }

    #[test]
    fn catalog_cut_labels_match_across_title_formats_without_merging_distinct_cuts() {
        for (title, source_title, other_cut) in [
            (
                "Feels Like Summer - Acoustic",
                "Feels Like Summer (Acoustic Version)",
                "Feels Like Summer",
            ),
            (
                "Truck Drivin' Man - Demo Version",
                "Truck Drivin' Man (Demo)",
                "Truck Drivin' Man (Live)",
            ),
            (
                "Black Coffee - Single Version",
                "Black Coffee (Single Version)",
                "Black Coffee (Album Version)",
            ),
            (
                "Ritmo De La Noche - Radio Version",
                "Ritmo De La Noche (Radio Version)",
                "Ritmo De La Noche (Extended Version)",
            ),
            (
                "Tightrope (the solo version)",
                "Tightrope (Solo Version)",
                "Tightrope (Radio Version)",
            ),
            (
                "Yo No Se Manana - Salsa Version",
                "Yo No Se Manana (Salsa Version)",
                "Yo No Se Manana (Bachata Version)",
            ),
            (
                "Lithium - 1992/Live at Reading",
                "Lithium (Live at Reading 1992)",
                "Lithium (Live at Reading 1993)",
            ),
        ] {
            let request = Track {
                title: title.into(),
                artist: "Test Artist".into(),
                duration_seconds: Some(200.0),
                ..Track::default()
            };
            let mut source = Candidate {
                provider: "youtube".into(),
                title: source_title.into(),
                duration_seconds: Some(200.0),
                source_metadata: Some(json!({"artists":["Test Artist"],"artistCount":1})),
                ..Candidate::default()
            };
            let result = assess(
                &request,
                &source,
                MatchLevel::Balanced,
                MatchStage::Resolved,
            );
            assert_eq!(
                result.dimensions.title,
                Comparison::Agree,
                "{title}: {result:?}"
            );
            assert_eq!(
                result.dimensions.version,
                Comparison::Agree,
                "{title}: {result:?}"
            );
            assert_eq!(result.action, MatchAction::Accept, "{title}: {result:?}");

            source.title = other_cut.into();
            let result = assess(
                &request,
                &source,
                MatchLevel::Balanced,
                MatchStage::Resolved,
            );
            assert_ne!(
                result.action,
                MatchAction::Accept,
                "{other_cut}: {result:?}"
            );
        }
    }

    #[test]
    fn vocal_edit_full_metadata_identifies_all_requested_performers() {
        let request = Track {
            artist: "El Búho, Gotopo".into(),
            title: "Mañana Tepotzlan - Vocal Edit".into(),
            duration_seconds: Some(270.0),
            provenance: json!({"catalog":{"artistCount":2,"artists":[
                {"name":"El Búho","provider":"spotify","id":"1I7FVmvisCtSFzmm87mbLR"},
                {"name":"Gotopo","provider":"spotify","id":"0rmwkyTOL6DJ3GISXikmUF"}
            ],"provider":"spotify","verified":true}}),
            ..Track::default()
        };
        let mut candidate = Candidate {
            id: "youtube:2fT_ojy_tYc".into(),
            provider: "youtube".into(),
            title: "Mañana Tepotzlan (Vocal Edit)".into(),
            duration_seconds: Some(270.0),
            confidence: "low".into(),
            source_metadata: Some(json!({"artistCount":2,"artists":["El Búho","Gotopo"],
                "catalogTitle":"Mañana Tepotzlan (Vocal Edit)","track":"Mañana Tepotzlan (Vocal Edit)",
                "extractor":true,"resolvedProviderId":"2fT_ojy_tYc","sourceMetadataOrigin":"ytDlpFullInfo"})),
            ..Candidate::default()
        };
        let resolved = assess(
            &request,
            &candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
        );
        assert_eq!(resolved.action, MatchAction::Accept, "{resolved:?}");
        candidate.title = "Mañana Tepotzlan (Radio Edit)".into();
        candidate.source_metadata.as_mut().unwrap()["catalogTitle"] =
            json!("Mañana Tepotzlan (Radio Edit)");
        candidate.source_metadata.as_mut().unwrap()["track"] =
            json!("Mañana Tepotzlan (Radio Edit)");
        assert_ne!(
            assess(
                &request,
                &candidate,
                MatchLevel::Balanced,
                MatchStage::Resolved
            )
            .action,
            MatchAction::Accept
        );
    }

    fn soulseek_candidate(filename: &str) -> Candidate {
        let basename = filename
            .rsplit(['/', '\\'])
            .next()
            .unwrap()
            .rsplit_once('.')
            .unwrap()
            .0;
        let observations =
            crate::recording_filename::verified_filename_observations(filename, basename).unwrap();
        Candidate {
            provider: "slskd".into(),
            id: "slskd:fixture".into(),
            title: basename.into(),
            duration_seconds: Some(141.5),
            source_metadata: Some(serde_json::json!({
                "sourceMetadataOrigin":"slskdFilename",
                "filenameObservations":observations
            })),
            source: Some(CandidateSource::Soulseek {
                username: "peer".into(),
                filename: filename.into(),
                size_bytes: 1_000_000,
                bitrate_kbps: None,
                search_id: None,
                batch_id: None,
                transfer_id: None,
            }),
            ..Candidate::default()
        }
    }

    #[test]
    fn soulseek_filename_observations_are_verified_caption_evidence_only() {
        let request = Track {
            artist: "Bulgarian State Television Female Choir".into(),
            title: "Pilentze Pee".into(),
            duration_seconds: Some(141.5),
            ..Track::default()
        };
        let candidate = soulseek_candidate(
            "Music/Bulgarian State Television Female Choir/Le Mystere/01 - Pilentze Pee.flac",
        );
        let prepared = prepare(&request, &candidate);
        let candidate_evidence = prepared.candidate_evidence();
        let filename_title = candidate_evidence
            .texts
            .iter()
            .find(|observation| {
                observation.origin.field == "sourceMetadata.filenameObservations.normalizedTitle"
            })
            .unwrap();
        let folder_artist = candidate_evidence
            .performers
            .iter()
            .find(|observation| {
                observation.origin.field == "sourceMetadata.filenameObservations.folderArtist"
            })
            .unwrap();
        assert_eq!(
            filename_title.origin.source_group,
            folder_artist.origin.source_group
        );
        assert_eq!(
            filename_title.origin.authority,
            EvidenceAuthority::UploaderCaption
        );
        assert_eq!(
            folder_artist.origin.authority,
            EvidenceAuthority::UploaderCaption
        );
        assert!(!folder_artist.complete);

        let balanced = assess(
            &request,
            &candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
        );
        assert_eq!(balanced.dimensions.title, Comparison::Agree);
        assert_eq!(balanced.dimensions.artists, Comparison::Agree);
        assert_eq!(balanced.relationship, MatchRelationship::Probable);
        assert_eq!(balanced.action, MatchAction::Accept);
        assert!(balanced.reasons.contains(&MatchReason::FilenameCaptionOnly));
        let evidence = balanced.evidence.unwrap();
        assert_eq!(evidence.proof_strength, ProofStrength::MetadataOnly);
        assert!(!evidence.complete_performer_credits);
        assert!(!evidence.requested_performer_credits_complete);
        assert_eq!(
            evidence.dimensions,
            MatchDimensions {
                title: Comparison::Agree,
                artists: Comparison::Agree,
                guests: Comparison::Unknown,
                version: Comparison::Unknown,
                runtime: Comparison::Agree,
                isrc: Comparison::Unknown,
                work: Comparison::Unknown,
            }
        );

        let exact = assess(
            &request,
            &candidate,
            MatchLevel::Exact,
            MatchStage::Resolved,
        );
        assert_ne!(exact.action, MatchAction::Accept);

        let mut no_runtime = request.clone();
        no_runtime.duration_seconds = None;
        assert_ne!(
            assess(
                &no_runtime,
                &candidate,
                MatchLevel::Balanced,
                MatchStage::Resolved
            )
            .action,
            MatchAction::Accept,
            "a matching filename and folder alone do not identify the recording"
        );
        let wrong_title = soulseek_candidate(
            "Music/Bulgarian State Television Female Choir/Le Mystere/01 - Different Song.flac",
        );
        assert_ne!(
            assess(
                &request,
                &wrong_title,
                MatchLevel::Flexible,
                MatchStage::Resolved
            )
            .action,
            MatchAction::Accept,
            "folder artist alone is insufficient"
        );
        let mut missing_guest = request.clone();
        missing_guest.title = "Pilentze Pee (feat. Guest Singer)".into();
        assert_ne!(
            assess(
                &missing_guest,
                &candidate,
                MatchLevel::Balanced,
                MatchStage::Resolved
            )
            .action,
            MatchAction::Accept,
            "a requested guest must be supported by the filename evidence"
        );

        let mut wrong_version = soulseek_candidate(
            "Music/Bulgarian State Television Female Choir/Le Mystere/01 - Pilentze Pee (Live).flac",
        );
        let version = assess(
            &request,
            &wrong_version,
            MatchLevel::Balanced,
            MatchStage::Resolved,
        );
        assert_eq!(version.dimensions.version, Comparison::Conflict);
        assert_eq!(version.action, MatchAction::Reject);

        let mut stale = soulseek_candidate(
            "Music/Bulgarian State Television Female Choir/Le Mystere/03 - Other Song.flac",
        );
        stale.source_metadata.as_mut().unwrap()["filenameObservations"]["normalizedTitle"] =
            serde_json::json!("Pilentze Pee");
        let stale_assessment = assess(&request, &stale, MatchLevel::Balanced, MatchStage::Resolved);
        assert_ne!(stale_assessment.dimensions.title, Comparison::Agree);

        // The same fields on an untyped/other-provider candidate are ignored.
        wrong_version.provider = "youtube".into();
        wrong_version.source = None;
        let forged = assess(
            &request,
            &wrong_version,
            MatchLevel::Balanced,
            MatchStage::Resolved,
        );
        assert_eq!(forged.dimensions.version, Comparison::Conflict);
        assert_eq!(forged.action, MatchAction::Reject);
        let forged_input = prepare(&request, &wrong_version);
        assert!(!forged_input
            .candidate_evidence()
            .texts
            .iter()
            .any(|observation| observation.origin.field.contains("filenameObservations")));
        assert!(!forged_input
            .candidate_evidence()
            .performers
            .iter()
            .any(|observation| observation.origin.field.contains("filenameObservations")));
    }

    #[test]
    fn soulseek_title_first_caption_is_weak_exact_title_and_open_credit_evidence() {
        let request = Track {
            artist: "Lamomali & Yamê".into(),
            title: "Totem".into(),
            duration_seconds: Some(179.582),
            isrc: Some("FR11Y2500030".into()),
            provenance: json!({
                "artistCredits":[
                    {"name":"Lamomali","role":"artist credit"},
                    {"name":"Yamê","role":"artist credit"}
                ],
                "manualFields":{}
            }),
            ..Track::default()
        };
        let filename = "Music/Lamomali/Lamomali Totem/1-57. Totem - Lamomali, -M-, Yamê, Fatoumata Diawara, Toumani Diabaté, Balla Diabaté.flac";
        let mut candidate = soulseek_candidate(filename);
        candidate.duration_seconds = Some(179.5);

        let prepared = prepare(&request, &candidate);
        let title_evidence = prepared
            .candidate_evidence()
            .texts
            .iter()
            .find(|observation| {
                observation.origin.field == "sourceMetadata.filenameObservations.titleFirstTitle"
            })
            .expect("exact left-side title is retained as its own weak observation");
        assert_eq!(title_evidence.parsed.base_title, "Totem");
        assert_eq!(
            title_evidence.origin.authority,
            EvidenceAuthority::UploaderCaption
        );
        let title_first_credits = prepared
            .candidate_evidence()
            .performers
            .iter()
            .filter(|observation| {
                observation.origin.field == "sourceMetadata.filenameObservations.titleFirstCredit"
            })
            .collect::<Vec<_>>();
        assert!(title_first_credits.len() >= 5);
        assert!(title_first_credits.iter().all(|credit| {
            credit.origin.authority == EvidenceAuthority::UploaderCaption && !credit.complete
        }));

        let balanced = assess(
            &request,
            &candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
        );
        assert_eq!(balanced.dimensions.title, Comparison::Agree);
        assert_eq!(balanced.dimensions.artists, Comparison::Agree);
        assert_eq!(balanced.dimensions.runtime, Comparison::Agree);
        assert_eq!(balanced.relationship, MatchRelationship::Probable);
        assert_eq!(balanced.action, MatchAction::Accept);
        assert!(balanced.reasons.contains(&MatchReason::FilenameCaptionOnly));
        let evidence = balanced.evidence.unwrap();
        assert_eq!(evidence.proof_strength, ProofStrength::MetadataOnly);
        assert!(!evidence.complete_performer_credits);
        assert!(!evidence.requested_performer_credits_complete);
        assert!(!evidence.extra_performers.is_empty());
        assert_ne!(
            assess(
                &request,
                &candidate,
                MatchLevel::Exact,
                MatchStage::Resolved
            )
            .action,
            MatchAction::Accept,
            "filename captions cannot prove the complete recording credit set"
        );
        let flexible = assess(
            &request,
            &candidate,
            MatchLevel::Flexible,
            MatchStage::Resolved,
        );
        assert_eq!(flexible.dimensions.title, Comparison::Agree);
        assert_eq!(flexible.dimensions.artists, Comparison::Agree);
        assert_eq!(flexible.dimensions.runtime, Comparison::Agree);
        assert_eq!(flexible.relationship, MatchRelationship::Probable);
        assert_eq!(flexible.action, MatchAction::Accept);
        let flexible_evidence = flexible.evidence.unwrap();
        assert_eq!(
            flexible_evidence.proof_strength,
            ProofStrength::MetadataOnly
        );
        assert!(!flexible_evidence.complete_performer_credits);
        assert!(!flexible_evidence.requested_performer_credits_complete);

        let wrong_title = soulseek_candidate(
            "Music/Lamomali/Lamomali Totem/1-57. Other Song - Lamomali, Yamê.flac",
        );
        assert_ne!(
            assess(
                &request,
                &wrong_title,
                MatchLevel::Balanced,
                MatchStage::Resolved
            )
            .action,
            MatchAction::Accept,
            "artist text cannot override a different left-side title"
        );

        let missing_requested_credit = soulseek_candidate(
            "Music/Lamomali/Lamomali Totem/1-57. Totem - Lamomali, Fatoumata Diawara.flac",
        );
        assert_ne!(
            assess(
                &request,
                &missing_requested_credit,
                MatchLevel::Balanced,
                MatchStage::Resolved
            )
            .action,
            MatchAction::Accept,
            "a title-first caption must account for every requested performer"
        );

        let conflicting_edition = soulseek_candidate(
            "Music/Lamomali/Lamomali Totem/1-57. Totem (Live) - Lamomali, Yamê.flac",
        );
        assert_ne!(
            assess(
                &request,
                &conflicting_edition,
                MatchLevel::Balanced,
                MatchStage::Resolved
            )
            .action,
            MatchAction::Accept,
            "the title-first parser cannot peel an edition annotation"
        );
    }

    #[test]
    fn browsed_soulseek_folder_row_keeps_raw_caption_assessable_for_explicit_selection() {
        // browse_soulseek_directory returns an artistless row whose title is
        // the verified normalized filename caption. The actual source locator
        // remains attached as audioCandidate and is later checked by the
        // explicit-folder selector; this assessment must preserve title and
        // runtime agreement without inventing canonical performer credits.
        let filename = "Music/Lamomali/Lamomali Totem/1-57. Totem - Lamomali, -M-, Yamê, Fatoumata Diawara, Toumani Diabaté, Balla Diabaté.flac";
        let mut candidate = soulseek_candidate(filename);
        candidate.duration_seconds = Some(179.5);
        let normalized_title = candidate.source_metadata.as_ref().unwrap()["filenameObservations"]
            ["normalizedTitle"]
            .as_str()
            .unwrap()
            .to_owned();
        let browsed_row = Track {
            id: candidate.id.clone(),
            provider: "slskd".into(),
            provider_id: "fixture".into(),
            artist: String::new(),
            title: normalized_title,
            duration_seconds: candidate.duration_seconds,
            provenance: json!({
                "sourceKind":"soulseekFolder",
                "audioCandidate":candidate,
                "identity":"unverified peer filename"
            }),
            ..Track::default()
        };

        let assessment = assess(
            &browsed_row,
            &candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
        );
        assert_eq!(assessment.dimensions.title, Comparison::Agree);
        assert_eq!(assessment.dimensions.runtime, Comparison::Agree);
        assert_eq!(assessment.dimensions.artists, Comparison::Unknown);
        assert_ne!(assessment.action, MatchAction::Reject);
        assert_ne!(assessment.action, MatchAction::Accept);
        assert_eq!(browsed_row.provider, "slskd");
        assert_eq!(browsed_row.id, candidate.id);
        assert_eq!(browsed_row.provenance["sourceKind"], "soulseekFolder");
    }

    #[test]
    fn all_three_levels_serialize_and_assess() {
        for l in [
            MatchLevel::Exact,
            MatchLevel::Balanced,
            MatchLevel::Flexible,
        ] {
            let a = assess(&track(), &cand(), l, MatchStage::Resolved);
            assert_eq!(a.relationship, MatchRelationship::Exact);
            assert_eq!(a.action, MatchAction::Accept);
        }
    }
    #[test]
    fn conflicting_request_isrcs_require_enrichment_at_every_level() {
        let mut t = track();
        t.provenance = json!({"remoteCatalog":{"isrc":"USBBB2600002"}});
        for level in [
            MatchLevel::Exact,
            MatchLevel::Balanced,
            MatchLevel::Flexible,
        ] {
            let assessment = assess(&t, &cand(), level, MatchStage::Resolved);
            assert_eq!(assessment.relationship, MatchRelationship::Unresolved);
            assert_eq!(assessment.action, MatchAction::Enrich);
            assert!(assessment
                .reasons
                .contains(&MatchReason::ConflictingRequestIdentifiers));
        }
    }
    #[test]
    fn exact_recording_binding_can_supply_missing_runtime_but_not_override_conflicts() {
        let mut t = track();
        t.duration_seconds = None;
        t.isrc = None;
        let recording_id = "ec12bebd-e1b9-42ff-892b-4aa4825ac8ea";
        t.provenance["recordingId"] = json!(recording_id);
        let mut c = cand();
        c.id = format!("musicbrainz:{recording_id}");
        c.source_metadata.as_mut().unwrap()["provider"] = json!("musicbrainz");
        c.source_metadata.as_mut().unwrap()["verified"] = json!(true);
        c.duration_seconds = None;
        c.source_metadata.as_mut().unwrap()["duration"] = Value::Null;
        c.source_metadata.as_mut().unwrap()["isrc"] = Value::Null;
        c.source_metadata.as_mut().unwrap()["recordingId"] = json!(recording_id);
        for level in [MatchLevel::Exact, MatchLevel::Balanced] {
            let assessment = assess(&t, &c, level, MatchStage::Resolved);
            assert_eq!(assessment.relationship, MatchRelationship::Exact);
            assert_eq!(assessment.action, MatchAction::Accept);
        }

        let mut wrong_artist = c.clone();
        wrong_artist.source_metadata.as_mut().unwrap()["artists"] = json!(["Other Artist"]);
        let assessment = assess(&t, &wrong_artist, MatchLevel::Exact, MatchStage::Resolved);
        assert_eq!(assessment.action, MatchAction::Reject);
        assert_eq!(assessment.dimensions.artists, Comparison::Conflict);

        let mut wrong_version = c;
        t.version = Some("Remix".into());
        wrong_version.source_metadata.as_mut().unwrap()["version"] = json!("Live");
        let assessment = assess(&t, &wrong_version, MatchLevel::Exact, MatchStage::Resolved);
        assert_eq!(assessment.action, MatchAction::Reject);
        assert_eq!(assessment.dimensions.version, Comparison::Conflict);
    }
    #[test]
    fn wrong_guest_is_rejected() {
        let mut t = track();
        t.title = "Song (feat. Guest)".into();
        let mut c = cand();
        c.source_metadata.as_mut().unwrap()["artists"] = json!(["Main Artist", "Other Guest"]);
        assert_eq!(
            assess(&t, &c, MatchLevel::Balanced, MatchStage::Resolved).action,
            MatchAction::Reject
        );
    }
    #[test]
    fn missing_duration_can_be_balanced_with_verified_full_credits() {
        let mut c = cand();
        c.duration_seconds = None;
        c.source_metadata
            .as_mut()
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("duration");
        assert_ne!(
            assess(&track(), &c, MatchLevel::Balanced, MatchStage::Resolved).relationship,
            MatchRelationship::Unresolved
        );
    }
    #[test]
    fn balanced_accepts_complete_caption_credits_when_request_runtime_is_missing() {
        let mut t = track();
        t.artist = "Holger Czukay, Jah Wobble & Jaki Liebezeit".into();
        t.title = "How Much Are They?".into();
        t.duration_seconds = None;
        t.isrc = None;
        let c = Candidate {
            provider: "youtube".into(),
            id: "youtube:caption-complete".into(),
            title: "Holger Czukay, Jah Wobble, Jaki Liebezeit - How Much Are They?".into(),
            duration_seconds: Some(289.0),
            source_metadata: Some(
                json!({"provider":"youtube","resolvedProviderId":"caption-complete","sourceMetadataOrigin":"ytDlpCandidateMetadata","artists":null,"channelId":"UCx"}),
            ),
            ..Candidate::default()
        };
        let balanced = assess(&t, &c, MatchLevel::Balanced, MatchStage::Resolved);
        assert_eq!(balanced.relationship, MatchRelationship::Probable);
        assert_eq!(balanced.action, MatchAction::Accept);
        let exact = assess(&t, &c, MatchLevel::Exact, MatchStage::Resolved);
        assert_ne!(exact.action, MatchAction::Accept);
        assert_ne!(exact.relationship, MatchRelationship::Exact);
    }

    #[test]
    fn flexible_unknown_length_needs_complete_credits_and_preserves_known_length_limits() {
        let mut request = track();
        request.isrc = None;
        request.duration_seconds = None;
        let mut candidate = Candidate {
            provider: "youtube".into(),
            id: "youtube:abcdefghijk".into(),
            title: "Main Artist - Song".into(),
            source_metadata: Some(json!({
                "provider": "youtube",
                "resolvedProviderId": "abcdefghijk",
                "sourceMetadataOrigin": "ytDlpFullInfo",
            })),
            ..Candidate::default()
        };
        let options = FlexibleMatchingOptions {
            allow_different_lengths: true,
            allow_unknown_length: true,
            ..Default::default()
        };
        let evaluate = |request: &Track, candidate: &Candidate, level| {
            assess_with_options(request, candidate, level, MatchStage::Resolved, &options).action
        };
        assert_ne!(
            assess(
                &request,
                &candidate,
                MatchLevel::Flexible,
                MatchStage::Resolved
            )
            .action,
            MatchAction::Accept
        );
        assert_eq!(
            evaluate(&request, &candidate, MatchLevel::Flexible),
            MatchAction::Accept
        );
        let unsupported = FlexibleMatchingOptions {
            version: 9,
            ..options
        };
        for stage in [MatchStage::Search, MatchStage::Resolved] {
            assert_eq!(
                assess_with_options(
                    &request,
                    &candidate,
                    MatchLevel::Flexible,
                    stage,
                    &unsupported
                ),
                assess(&request, &candidate, MatchLevel::Flexible, stage),
            );
        }
        for level in [MatchLevel::Exact, MatchLevel::Balanced] {
            assert_ne!(evaluate(&request, &candidate, level), MatchAction::Accept);
        }
        for bad_title in [
            "Another Artist - Song",
            "Main Artist - Other",
            "Main Artist - Song (Cover)",
        ] {
            let different = Candidate {
                title: bad_title.into(),
                ..candidate.clone()
            };
            assert_ne!(
                evaluate(&request, &different, MatchLevel::Flexible),
                MatchAction::Accept
            );
        }
        candidate.source_metadata.as_mut().unwrap()["isPreview"] = json!(true);
        assert_eq!(
            evaluate(&request, &candidate, MatchLevel::Flexible),
            MatchAction::Reject
        );
        candidate.source_metadata.as_mut().unwrap()["isPreview"] = json!(false);
        request.duration_seconds = Some(200.0);
        candidate.duration_seconds = Some(260.0);
        assert_eq!(
            evaluate(&request, &candidate, MatchLevel::Flexible),
            MatchAction::Reject
        );
    }

    #[test]
    fn composite_provider_credit_is_expanded_only_to_requested_people() {
        let mut t = track();
        t.artist = "Nipsey Hussle, Bino Rideaux, Static Major".into();
        t.title = "Reckless (feat. Static Major)".into();
        t.duration_seconds = None;
        t.isrc = None;
        let candidate = |artist: &str, title: &str| Candidate {
            id: "soundcloud:caption-composite".into(),
            provider: "soundcloud".into(),
            title: title.into(),
            duration_seconds: Some(139.0),
            source_metadata: Some(
                json!({"provider":"soundcloud","resolvedProviderId":"caption-composite","sourceMetadataOrigin":"ytDlpCandidateMetadata","artists":[artist],"artistCount":1}),
            ),
            ..Candidate::default()
        };
        let good = candidate(
            "Nipsey Hussle, Bino Rideaux",
            "Nipsey Hussle, Bino Rideaux & Static Major - Reckless (feat. Static Major)",
        );
        let assessment = assess(&t, &good, MatchLevel::Balanced, MatchStage::Resolved);
        assert_eq!(assessment.relationship, MatchRelationship::Probable);
        assert_eq!(assessment.action, MatchAction::Accept);

        let missing = candidate(
            "Nipsey Hussle, Bino Rideaux",
            "Nipsey Hussle & Bino Rideaux - Reckless",
        );
        let assessment = assess(&t, &missing, MatchLevel::Balanced, MatchStage::Resolved);
        assert_ne!(assessment.action, MatchAction::Accept);

        let wrong = candidate(
            "Nipsey Hussle, Bino Rideaux, Other Guest",
            "Nipsey Hussle, Bino Rideaux & Other Guest - Reckless (feat. Other Guest)",
        );
        assert_eq!(
            assess(&t, &wrong, MatchLevel::Balanced, MatchStage::Resolved).action,
            MatchAction::Reject
        );
    }

    #[test]
    fn comma_in_single_band_name_is_not_split_into_people() {
        let mut t = track();
        t.artist = "Earth, Wind & Fire".into();
        let mut c = cand();
        c.source_metadata.as_mut().unwrap()["artists"] = json!(["Earth, Wind & Fire"]);
        c.source_metadata.as_mut().unwrap()["artistCount"] = json!(1);
        assert_eq!(
            assess(&t, &c, MatchLevel::Balanced, MatchStage::Resolved).action,
            MatchAction::Accept
        );
    }

    #[test]
    fn balanced_allows_only_small_timing_variance_with_full_authoritative_identity() {
        let mut t = track();
        t.artist = "John Denver".into();
        t.title = "Matthew".into();
        t.duration_seconds = Some(222.426);
        t.isrc = None;
        let topic = Candidate {
            provider: "youtube".into(),
            id: "youtube:MatthewTop1".into(),
            title: "John Denver - Matthew".into(),
            duration_seconds: Some(228.0),
            uploader: Some("John Denver - Topic".into()),
            source_metadata: Some(json!({
                "provider":"youtube", "channel":"John Denver - Topic",
                "resolvedProviderId":"MatthewTop1", "sourceMetadataOrigin":"ytDlpFullInfo",
                "channelId":"UC-cnCe5zradDZlcI8YZboBg", "artist":"John Denver",
                "artists":["John Denver"], "artistCount":1,
                "performerCreditsComplete":true, "track":"Matthew",
                "descriptionCreditLine":"Matthew · John Denver", "duration":228.0
            })),
            ..Candidate::default()
        };
        let accepted = assess(&t, &topic, MatchLevel::Balanced, MatchStage::Resolved);
        assert_eq!(accepted.relationship, MatchRelationship::Probable);
        assert_eq!(accepted.action, MatchAction::Accept);
        assert!(accepted
            .reasons
            .contains(&MatchReason::RuntimeVarianceAccepted));
        assert_eq!(accepted.dimensions.runtime, Comparison::Conflict);
        assert_ne!(
            assess(&t, &topic, MatchLevel::Exact, MatchStage::Resolved).action,
            MatchAction::Accept
        );

        let flat = Candidate {
            provider: "youtube".into(),
            title: "John Denver - Matthew".into(),
            duration_seconds: Some(216.0),
            source_metadata: Some(
                json!({"provider":"youtube","artists":["John Denver"],"artistCount":1,"track":"Matthew","duration":216.0}),
            ),
            ..Candidate::default()
        };
        assert_eq!(
            assess(&t, &flat, MatchLevel::Balanced, MatchStage::Resolved).action,
            MatchAction::Reject
        );

        let locator = Candidate {
            provider: "youtube".into(),
            title: "John Denver - Matthew".into(),
            duration_seconds: Some(228.0),
            source_metadata: Some(json!({
                "provider":"youtube", "playbackMusicCatalogCandidate":true,
                "catalogTitle":"John Denver - Matthew", "catalogArtist":"John Denver",
                "duration":228.0
            })),
            ..Candidate::default()
        };
        let provisional = assess(&t, &locator, MatchLevel::Balanced, MatchStage::Search);
        assert_eq!(provisional.relationship, MatchRelationship::Probable);
        assert_eq!(provisional.action, MatchAction::Inspect);
        assert_eq!(
            assess(&t, &locator, MatchLevel::Balanced, MatchStage::Resolved).action,
            MatchAction::Reject
        );

        let mut wrong_version = topic.clone();
        wrong_version.source_metadata.as_mut().unwrap()["track"] = json!("Matthew (Live)");
        assert_eq!(
            assess(
                &t,
                &wrong_version,
                MatchLevel::Balanced,
                MatchStage::Resolved
            )
            .action,
            MatchAction::Reject
        );
        assert_eq!(
            assess(&t, &wrong_version, MatchLevel::Balanced, MatchStage::Search).action,
            MatchAction::Reject
        );
        let mut wrong_guest_track = t.clone();
        wrong_guest_track.title = "Matthew (feat. Guest)".into();
        let mut wrong_guest = topic.clone();
        wrong_guest.title = "John Denver - Matthew (feat. Other Guest)".into();
        wrong_guest.source_metadata.as_mut().unwrap()["track"] =
            json!("Matthew (feat. Other Guest)");
        wrong_guest.source_metadata.as_mut().unwrap()["descriptionCreditLine"] =
            json!("Matthew (feat. Other Guest) · John Denver");
        assert_eq!(
            assess(
                &wrong_guest_track,
                &wrong_guest,
                MatchLevel::Balanced,
                MatchStage::Resolved
            )
            .action,
            MatchAction::Reject
        );

        let mut too_far = topic;
        too_far.duration_seconds = Some(210.0);
        too_far.source_metadata.as_mut().unwrap()["duration"] = json!(210.0);
        assert_eq!(
            assess(&t, &too_far, MatchLevel::Balanced, MatchStage::Resolved).action,
            MatchAction::Reject
        );
    }

    #[test]
    fn game_level_caption_is_contextual_title_evidence_not_artist_proof() {
        let mut t = track();
        t.artist = "Pengus".into();
        t.title = "Level 2 - Miami (Insane)".into();
        t.album = Some("Neon Drive Game Soundtrack".into());
        t.duration_seconds = Some(98.0);
        t.isrc = None;
        let candidate = Candidate {
            provider: "youtube".into(),
            title: "Miami (by Pengus) | Insane Difficulty".into(),
            duration_seconds: Some(110.0),
            source_metadata: Some(json!({
                "provider":"youtube",
                "track":"NEON DRIVE Level 2 - Miami (by Pengus) | Insane Difficulty",
                "catalogTitle":"NEON DRIVE Level 2 - Miami (by Pengus) | Insane Difficulty",
                "duration":110.0,
                "sourceMetadataOrigin":"ytDlpCandidateMetadata"
            })),
            ..Candidate::default()
        };
        let search = assess(&t, &candidate, MatchLevel::Flexible, MatchStage::Search);
        assert_eq!(search.action, MatchAction::Inspect);
        assert_eq!(search.dimensions.title, Comparison::Agree);
        assert_eq!(search.dimensions.version, Comparison::Agree);
        assert_eq!(search.dimensions.artists, Comparison::Unknown);
        assert!(search
            .reasons
            .contains(&MatchReason::TitleCreditHintUnverified));
        assert_ne!(search.relationship, MatchRelationship::Exact);

        let resolved = assess(&t, &candidate, MatchLevel::Flexible, MatchStage::Resolved);
        assert_ne!(resolved.action, MatchAction::Accept);

        let mut wrong_album = t.clone();
        wrong_album.album = Some("Unrelated Game Soundtrack".into());
        assert_eq!(
            assess(
                &wrong_album,
                &candidate,
                MatchLevel::Flexible,
                MatchStage::Search
            )
            .action,
            MatchAction::Reject
        );
        let wrong_level = Candidate {
            source_metadata: Some(json!({
                "provider":"youtube",
                "track":"NEON DRIVE Level 3 - Miami (by Pengus) | Insane Difficulty",
                "duration":110.0
            })),
            ..candidate.clone()
        };
        assert_eq!(
            assess(&t, &wrong_level, MatchLevel::Flexible, MatchStage::Search).action,
            MatchAction::Reject
        );
        let wrong_difficulty = Candidate {
            source_metadata: Some(json!({
                "provider":"youtube",
                "track":"NEON DRIVE Level 2 - Miami (by Pengus) | Hard Difficulty",
                "duration":110.0
            })),
            ..candidate.clone()
        };
        assert_eq!(
            assess(
                &t,
                &wrong_difficulty,
                MatchLevel::Flexible,
                MatchStage::Search
            )
            .action,
            MatchAction::Reject
        );
        let no_runtime = Candidate {
            duration_seconds: None,
            source_metadata: Some(json!({
                "provider":"youtube",
                "track":"NEON DRIVE Level 2 - Miami (by Pengus) | Insane Difficulty"
            })),
            ..candidate
        };
        assert_eq!(
            assess(&t, &no_runtime, MatchLevel::Flexible, MatchStage::Search).action,
            MatchAction::Reject
        );
    }

    #[test]
    fn game_difficulty_normalization_does_not_relabel_ordinary_mix_versions() {
        assert_eq!(
            semantic_version("Level 2 - Miami (Hard)", "Hard"),
            semantic_version("Level 2 - Miami (Hard Difficulty)", "Hard Difficulty")
        );
        assert_ne!(
            semantic_version("Song", "Hard Mix"),
            semantic_version("Song", "Hard Difficulty")
        );
    }
    #[test]
    fn whitelisted_bound_catalog_without_runtime_is_accepted_at_balanced() {
        let mut t = track();
        t.duration_seconds = None;
        t.isrc = None;
        let c = Candidate {
            provider: "monochrome".into(),
            id: "monochrome:12345678901234567".into(),
            title: "Lucas Santtana & Arto Lindsay - Nighttime in the Backyard".into(),
            source_metadata: Some(
                json!({"provider":"monochrome","trackId":"12345678901234567","catalogTitle":"Nighttime in the Backyard","artistNames":["Lucas Santtana","Arto Lindsay"],"artistCount":2,"performerCreditsComplete":true}),
            ),
            ..Candidate::default()
        };
        t.artist = "Lucas Santtana & Arto Lindsay".into();
        t.title = "Nighttime in the Backyard".into();
        let a = assess(&t, &c, MatchLevel::Balanced, MatchStage::Resolved);
        assert_eq!(a.action, MatchAction::Accept);
        assert_eq!(a.relationship, MatchRelationship::Probable);
        assert_eq!(
            assess(&t, &c, MatchLevel::Exact, MatchStage::Resolved).action,
            MatchAction::Inspect
        );
    }
    #[test]
    fn resolved_youtube_with_structured_identity_can_be_accepted() {
        let c = Candidate {
            provider: "youtube".into(),
            title: "Main Artist - Song".into(),
            duration_seconds: Some(200.),
            source_metadata: Some(
                json!({"provider":"youtube","track":"Song","artists":["Main Artist"],"duration":200.}),
            ),
            ..Candidate::default()
        };
        assert_eq!(
            assess(&track(), &c, MatchLevel::Balanced, MatchStage::Resolved).action,
            MatchAction::Accept
        );
        assert_eq!(
            assess(&track(), &c, MatchLevel::Balanced, MatchStage::Search).action,
            MatchAction::Inspect
        );
    }
    #[test]
    fn monochrome_isrc_identity_accepts_unknown_version_but_requested_version_enriches() {
        let t = track();
        let c = Candidate {
            provider: "monochrome".into(),
            id: "monochrome:recording-1".into(),
            title: "Main Artist - Song".into(),
            duration_seconds: Some(200.),
            source_metadata: Some(json!({
                "provider":"monochrome", "track":"Song", "artists":["Main Artist"],
                "duration":200.0, "isrc":"USABC2600001"
            })),
            ..Candidate::default()
        };
        let assessment = assess(&t, &c, MatchLevel::Balanced, MatchStage::Resolved);
        assert_eq!(assessment.dimensions.isrc, Comparison::Agree);
        assert_eq!(assessment.dimensions.version, Comparison::Unknown);
        assert_eq!(assessment.relationship, MatchRelationship::Exact);
        assert_eq!(assessment.action, MatchAction::Accept);

        let mut requested_version = t;
        requested_version.version = Some("Live".into());
        let assessment = assess(
            &requested_version,
            &c,
            MatchLevel::Balanced,
            MatchStage::Resolved,
        );
        assert_eq!(assessment.action, MatchAction::Enrich);
    }

    #[test]
    fn verified_channel_structured_accent_credits_preserve_identity_guards() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../src-tauri/tests/fixtures/macha-official-youtube-identity.json"
        ))
        .unwrap();
        let source = &fixture["source"];
        let request = Track {
            title: "La Nave del Olvido".into(),
            artist: "Macha Y El Bloque Depresivo, Alvaro Henriquez".into(),
            duration_seconds: Some(235.542),
            provenance: json!({"artistCredits":[
                {"name":"Macha Y El Bloque Depresivo"}, {"name":"Alvaro Henriquez"}
            ]}),
            ..Track::default()
        };
        let candidate = Candidate {
            provider: "youtube".into(),
            id: "youtube:xAJxfiF_0-w".into(),
            title: request.title.clone(),
            duration_seconds: Some(236.0),
            source_metadata: Some(json!({
                "provider":"youtube", "resolvedProviderId":"xAJxfiF_0-w",
                "sourceMetadataOrigin":"ytDlpFullInfo", "track":"La Nave del Olvido",
                "channel":source["channel"], "channelIsVerified":source["channel_is_verified"],
                "artists":source["artists"],
                "artistCount":source["artists"].as_array().unwrap().len(), "duration":source["duration"]
            })),
            ..Candidate::default()
        };
        for stage in [MatchStage::Search, MatchStage::Resolved] {
            let result = assess(&request, &candidate, MatchLevel::Balanced, stage);
            assert!(
                matches!(result.action, MatchAction::Enrich | MatchAction::Inspect),
                "{result:?}"
            );
            assert_eq!(result.dimensions.artists, Comparison::Agree);
        }
        assert_eq!(
            assess(
                &request,
                &candidate,
                MatchLevel::Balanced,
                MatchStage::Resolved
            )
            .action,
            MatchAction::Enrich
        );
        let mut candidate = candidate;
        candidate.source_metadata.as_mut().unwrap()["artists"] =
            json!(["Macha Y El Bloque Depresivo", "Alvaro Henríquez"]);
        candidate.source_metadata.as_mut().unwrap()["artistCount"] = json!(2);
        assert_eq!(
            assess(
                &request,
                &candidate,
                MatchLevel::Balanced,
                MatchStage::Resolved
            )
            .action,
            MatchAction::Accept
        );
        for patch in [
            json!({"resolvedProviderId":"wrong"}),
            json!({"channelIsVerified":false}),
            json!({"channel":"Other Artist Official"}),
            json!({"sourceMetadataOrigin":"ytDlpCandidateMetadata"}),
            json!({"identityMetadataUncertain":true}),
            json!({"artists":["Macha Y El Bloque Depresivo","Other Singer"]}),
            json!({"duration":190.0}),
            json!({"track":"La Nave del Olvido (Live)"}),
        ] {
            let mut changed = candidate.clone();
            changed
                .source_metadata
                .as_mut()
                .unwrap()
                .as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            assert_ne!(
                assess(
                    &request,
                    &changed,
                    MatchLevel::Balanced,
                    MatchStage::Resolved
                )
                .action,
                MatchAction::Accept,
                "{patch}"
            );
        }
        let mut closed = request;
        closed.provenance["performerCreditsComplete"] = json!(true);
        closed.provenance["manualFields"] = json!({"performerCreditsComplete":true});
        assert_ne!(
            assess(
                &closed,
                &candidate,
                MatchLevel::Balanced,
                MatchStage::Resolved
            )
            .action,
            MatchAction::Accept
        );
    }

    #[test]
    fn bound_collaboration_caption_matches_slash_and_accent_credits_in_balanced() {
        let request = Track {
            artist: "Macha Y El Bloque Depresivo, Alvaro Henriquez".into(),
            title: "La Nave del Olvido".into(),
            duration_seconds: Some(235.542),
            provenance: json!({"artistCredits":[
                {"name":"Macha Y El Bloque Depresivo", "providerId":"main"},
                {"name":"Alvaro Henriquez", "providerId":"guest"}
            ]}),
            ..Track::default()
        };
        let candidate = Candidate {
            provider: "youtube".into(),
            id: "youtube:H35xiJcS8RY".into(),
            title: "Macha y El Bloque Depresivo/Alvaro Henríquez - La Nave del Olvido".into(),
            duration_seconds: Some(231.0),
            source_metadata: Some(json!({
                "provider":"youtube", "resolvedProviderId":"H35xiJcS8RY",
                "sourceMetadataOrigin":"ytDlpFullInfo", "duration":231.0,
                "track":"Macha y El Bloque Depresivo/Alvaro Henríquez - La Nave del Olvido"
            })),
            ..Candidate::default()
        };
        let mut discovery = candidate.clone();
        discovery.duration_seconds = Some(232.0);
        discovery.source_metadata = Some(json!({
            "catalogTitle":discovery.title,"track":discovery.title,"duration":232,
            "extractor":true,"resolvedProviderId":"H35xiJcS8RY",
            "sourceMetadataOrigin":"ytDlpCandidateMetadata"
        }));
        assert_eq!(
            assess(
                &request,
                &discovery,
                MatchLevel::Balanced,
                MatchStage::Search
            )
            .action,
            MatchAction::Inspect
        );
        for level in [MatchLevel::Balanced, MatchLevel::Flexible] {
            let result = assess(&request, &candidate, level, MatchStage::Resolved);
            assert_eq!(result.action, MatchAction::Accept, "{result:?}");
            assert_eq!(result.dimensions.artists, Comparison::Agree);
            assert!(
                result
                    .evidence
                    .as_ref()
                    .unwrap()
                    .accent_folded_performer_match
            );
            assert_ne!(result.relationship, MatchRelationship::Alternative);
        }
        assert_ne!(
            assess(
                &request,
                &candidate,
                MatchLevel::Exact,
                MatchStage::Resolved
            )
            .action,
            MatchAction::Accept
        );
        for title in [
            "Macha y El Bloque Depresivo/Other Singer - La Nave del Olvido",
            "Macha y El Bloque Depresivo - La Nave del Olvido",
            "Macha y El Bloque Depresivo/Alvaro Henríquez/Other Singer - La Nave del Olvido",
            "Macha y El Bloque Depresivo/Alvaro Henríquez - Different Song",
            "Macha y El Bloque Depresivo/Alvaro Henríquez - La Nave del Olvido (Live)",
        ] {
            let mut changed = candidate.clone();
            changed.title = title.into();
            changed.source_metadata.as_mut().unwrap()["track"] = json!(title);
            assert_ne!(
                assess(
                    &request,
                    &changed,
                    MatchLevel::Balanced,
                    MatchStage::Resolved
                )
                .action,
                MatchAction::Accept,
                "{title}"
            );
        }
        for patch in [
            json!({"duration":210.0}),
            json!({"duration":null}),
            json!({"resolvedProviderId":"different"}),
            json!({"sourceMetadataOrigin":null}),
            json!({"identityMetadataUncertain":true}),
            json!({"artists":["Other Singer"]}),
            json!({"artist":"Other Singer"}),
            json!({"artists":"malformed"}),
        ] {
            let mut changed = candidate.clone();
            if patch.get("duration").is_some() {
                changed.duration_seconds = patch["duration"].as_f64();
            }
            changed
                .source_metadata
                .as_mut()
                .unwrap()
                .as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            let result = assess(
                &request,
                &changed,
                MatchLevel::Balanced,
                MatchStage::Resolved,
            );
            assert_ne!(result.action, MatchAction::Accept, "{patch}: {result:?}");
        }
        assert_eq!(
            request.artist,
            "Macha Y El Bloque Depresivo, Alvaro Henriquez"
        );
    }

    #[test]
    fn bound_collaboration_caption_preserves_compound_names_and_uses_known_joins() {
        let track = Track {
            artist: "AC/DC, Earth, Wind & Fire, Guest Artist".into(),
            title: "A Recording".into(),
            duration_seconds: Some(200.0),
            provenance: json!({"artistCredits":[
                {"name":"AC/DC"}, {"name":"Earth, Wind & Fire"}, {"name":"Guest Artist"}
            ]}),
            ..Track::default()
        };
        let candidate = |title: &str| Candidate {
            id: "youtube:H35xiJcS8RY".into(),
            provider: "youtube".into(),
            title: title.into(),
            duration_seconds: Some(200.0),
            source_metadata: Some(json!({
                "provider":"youtube", "resolvedProviderId":"H35xiJcS8RY",
                "sourceMetadataOrigin":"ytDlpFullInfo", "duration":200.0, "track":title
            })),
            ..Candidate::default()
        };
        let evaluate = |title| {
            assess(
                &track,
                &candidate(title),
                MatchLevel::Balanced,
                MatchStage::Resolved,
            )
        };
        for title in [
            "AC/DC x Earth, Wind & Fire with Guest Artist - A Recording",
            "Earth, Wind & Fire + AC/DC × Guest Artist - A Recording",
            "AC/DC / Earth, Wind & Fire and Guest Artist - A Recording",
        ] {
            let result = evaluate(title);
            assert_eq!(result.action, MatchAction::Accept, "{title}: {result:?}");
            assert_eq!(result.dimensions.artists, Comparison::Agree, "{title}");
        }
        let same_display = "AC/DC x Earth, Wind & Fire with Guest Artist";
        let same_display_track = Track {
            artist: same_display.into(),
            ..track.clone()
        };
        let same_display_candidate = candidate(&format!("{same_display} - A Recording"));
        assert_eq!(
            assess(
                &same_display_track,
                &same_display_candidate,
                MatchLevel::Balanced,
                MatchStage::Resolved,
            )
            .action,
            MatchAction::Accept
        );
        for title in [
            "AC / DC x Earth, Wind & Fire with Guest Artist - A Recording",
            "AC/DC x Earth, Wind & Fire with Wrong Guest - A Recording",
            "AC/DC x Earth, Wind & Fire with Guest Artist + - A Recording",
            "AC/DC x Earth, Wind & Fire with Guest Artist - A Recording (feat. Wrong Guest)",
            "AC/DC x Earth, Wind & Fire with Guest Artist - A Recording - with Wrong Guest",
        ] {
            let result = evaluate(title);
            assert_ne!(result.action, MatchAction::Accept, "{title}: {result:?}");
        }
        let mut unbound = candidate("AC/DC x Earth, Wind & Fire with Guest Artist - A Recording");
        unbound.source_metadata.as_mut().unwrap()["resolvedProviderId"] = json!("wrong");
        assert_ne!(
            assess(&track, &unbound, MatchLevel::Balanced, MatchStage::Resolved).action,
            MatchAction::Accept
        );
    }

    #[test]
    fn exact_recording_evidence_allows_only_comparison_level_accent_credit_variant() {
        let mut request = Track {
            artist: "Lamomali feat. Seu Jorge, Angélique Kidjo & Ibrahim Maalouf".into(),
            title: "Le peuple qui danse".into(),
            duration_seconds: Some(247.944),
            isrc: Some("FR11Y2500100".into()),
            provenance: json!({"artistCredits":[
                {"name":"Lamomali","role":"artist"},
                {"name":"Seu Jorge","role":"artist"},
                {"name":"Angélique Kidjo","role":"artist"},
                {"name":"Ibrahim Maalouf","role":"artist"}
            ]}),
            ..Track::default()
        };
        let candidate = Candidate {
            provider: "monochrome".into(),
            id: "monochrome:176810682602233856".into(),
            title: "Lamomali, -M-, Seu Jorge, Ibrahim Maalouf, Angelique Kidjo, Fatoumata Diawara, Toumani Diabaté, Balla Diabaté - Le peuple qui danse".into(),
            duration_seconds: Some(247.943),
            source_metadata: Some(json!({
                "provider":"monochrome",
                "trackId":"176810682602233856",
                "catalogTitle":"Le peuple qui danse",
                "artistNames":["Lamomali","-M-","Seu Jorge","Ibrahim Maalouf","Angelique Kidjo","Fatoumata Diawara","Toumani Diabaté","Balla Diabaté"],
                "artistCount":8,
                "duration":247.943,
                "isrc":"FR11Y2500100"
            })),
            ..Candidate::default()
        };
        let le_peuple_request = request.clone();

        for level in [MatchLevel::Balanced, MatchLevel::Flexible] {
            let assessment = assess(&request, &candidate, level, MatchStage::Resolved);
            assert_eq!(assessment.dimensions.title, Comparison::Agree);
            assert_eq!(assessment.dimensions.runtime, Comparison::Agree);
            assert_eq!(assessment.dimensions.isrc, Comparison::Agree);
            assert_eq!(assessment.dimensions.artists, Comparison::Agree);
            assert_eq!(assessment.action, MatchAction::Accept);
            let evidence = assessment.evidence.as_ref().unwrap();
            assert!(evidence
                .extra_performers
                .iter()
                .any(|credit| credit == "angelique kidjo"));
            assert!(evidence
                .extra_performers
                .iter()
                .any(|credit| credit == "fatoumata diawara"));
            assert!(
                assessment
                    .evidence
                    .as_ref()
                    .unwrap()
                    .accent_folded_performer_match
            );
        }
        let exact = assess(
            &request,
            &candidate,
            MatchLevel::Exact,
            MatchStage::Resolved,
        );
        assert_ne!(exact.action, MatchAction::Accept);

        // A different performer is not made equivalent by the accent fallback.
        request.artist = "Lamomali feat. Patrick Wilson".into();
        request.provenance = json!({"artistCredits":[
            {"name":"Lamomali","role":"artist"},
            {"name":"Patrick Wilson","role":"artist"}
        ]});
        request.title = "Secret Garden".into();
        request.isrc = Some("FR11Y2500120".into());
        request.duration_seconds = Some(251.68);
        let wrong_performer = Candidate {
            provider: "monochrome".into(),
            id: "monochrome:secret-garden".into(),
            title: "Lamomali - Secret Garden".into(),
            duration_seconds: Some(251.68),
            source_metadata: Some(json!({
                "provider":"monochrome","trackId":"secret-garden",
                "catalogTitle":"Secret Garden","artistNames":["Lamomali","Patrick Watson"],
                "artistCount":2,"duration":251.68,"isrc":"FR11Y2500120"
            })),
            ..Candidate::default()
        };
        for level in [MatchLevel::Balanced, MatchLevel::Flexible] {
            let assessment = assess(&request, &wrong_performer, level, MatchStage::Resolved);
            // Monochrome ID/count plus a partial artist array cannot prove
            // Patrick Watson is an exhaustive replacement for Patrick Wilson.
            assert_eq!(assessment.dimensions.artists, Comparison::Unknown);
            assert_ne!(assessment.action, MatchAction::Accept);
            assert!(
                !assessment
                    .evidence
                    .as_ref()
                    .unwrap()
                    .accent_folded_performer_match
            );
        }

        // Without the exact identifier, a similar accent spelling is not
        // enough to resolve otherwise plausible performer credits.
        let mut unbound = candidate.clone();
        unbound.source_metadata.as_mut().unwrap()["isrc"] = json!("USZZZ2600001");
        for level in [MatchLevel::Balanced, MatchLevel::Flexible] {
            let assessment = assess(&le_peuple_request, &unbound, level, MatchStage::Resolved);
            assert_eq!(assessment.dimensions.artists, Comparison::Unknown);
            assert_eq!(assessment.dimensions.isrc, Comparison::Conflict);
            assert_ne!(assessment.action, MatchAction::Accept);
            assert!(
                !assessment
                    .evidence
                    .as_ref()
                    .unwrap()
                    .accent_folded_performer_match
            );
        }

        // Multiple candidate credits with one folded key are ambiguous and
        // cannot satisfy a missing exact spelling through the fallback.
        let ambiguous_request = Track {
            artist: "José Álvarez".into(),
            title: "El Canto".into(),
            duration_seconds: Some(181.0),
            isrc: Some("FR11Y2500100".into()),
            ..Track::default()
        };
        let ambiguous_candidate = Candidate {
            provider: "monochrome".into(),
            id: "monochrome:ambiguous-accent-credits".into(),
            title: "José Álvarez - El Canto".into(),
            duration_seconds: Some(181.0),
            source_metadata: Some(json!({
                "provider":"monochrome","trackId":"ambiguous-accent-credits",
                "catalogTitle":"El Canto","artistNames":["Jose Alvarez","José Alvarez"],
                "artistCount":2,"duration":181.0,"isrc":"FR11Y2500100"
            })),
            ..Candidate::default()
        };
        for level in [MatchLevel::Balanced, MatchLevel::Flexible] {
            let assessment = assess(
                &ambiguous_request,
                &ambiguous_candidate,
                level,
                MatchStage::Resolved,
            );
            assert_eq!(assessment.dimensions.artists, Comparison::Conflict);
            assert!(
                !assessment
                    .evidence
                    .as_ref()
                    .unwrap()
                    .accent_folded_performer_match
            );
        }

        // Exact identifiers cannot suppress an explicit edition conflict.
        let mut remix = candidate.clone();
        remix.title = "Lamomali - Le peuple qui danse (Remix)".into();
        remix.source_metadata.as_mut().unwrap()["catalogTitle"] =
            json!("Le peuple qui danse (Remix)");
        remix.source_metadata.as_mut().unwrap()["version"] = json!("Remix");
        for level in [MatchLevel::Balanced, MatchLevel::Flexible] {
            let requested_original = Track {
                version: Some("Original".into()),
                ..le_peuple_request.clone()
            };
            let assessment = assess(&requested_original, &remix, level, MatchStage::Resolved);
            assert_eq!(assessment.dimensions.version, Comparison::Conflict);
            assert_ne!(assessment.action, MatchAction::Accept);
            assert!(
                !assessment
                    .evidence
                    .as_ref()
                    .unwrap()
                    .accent_folded_performer_match
            );
        }
    }
    #[test]
    fn exact_isrc_can_resolve_matching_base_title_with_unclassified_gloss() {
        let mut candidate = Candidate {
            provider: "youtube".into(),
            id: "youtube:gloss-row".into(),
            title: "Main Artist - Song (The Evening Gathering)".into(),
            duration_seconds: Some(200.0),
            source_metadata: Some(json!({
                "provider":"youtube",
                "trackId":"gloss-row",
                "track":"Song (The Evening Gathering)",
                "catalogTitle":"Song (The Evening Gathering)",
                "artistNames":["Main Artist"],
                "duration":200.0,
                "isrc":"USABC2600001"
            })),
            ..Candidate::default()
        };
        let balanced = assess(
            &track(),
            &candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
        );
        assert_eq!(balanced.dimensions.title, Comparison::Unknown);
        assert_eq!(balanced.dimensions.isrc, Comparison::Agree);
        assert_eq!(balanced.relationship, MatchRelationship::Probable);
        assert_eq!(balanced.action, MatchAction::Accept);
        assert!(balanced
            .reasons
            .contains(&MatchReason::UnresolvedAnnotation));
        assert_ne!(
            assess(
                &track(),
                &candidate,
                MatchLevel::Exact,
                MatchStage::Resolved
            )
            .action,
            MatchAction::Accept
        );

        candidate.title = "Wrong Artist - Song (The Evening Gathering)".into();
        candidate.source_metadata.as_mut().unwrap()["artistNames"] = json!(["Wrong Artist"]);
        let wrong_artist = assess(
            &track(),
            &candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
        );
        assert_eq!(wrong_artist.dimensions.artists, Comparison::Conflict);
        assert_eq!(wrong_artist.action, MatchAction::Reject);

        candidate.source_metadata.as_mut().unwrap()["artistNames"] = json!(["Main Artist"]);
        candidate.title = "Main Artist - Song (Live)".into();
        candidate.source_metadata.as_mut().unwrap()["track"] = json!("Song (Live)");
        candidate.source_metadata.as_mut().unwrap()["catalogTitle"] = json!("Song (Live)");
        let wrong_version = assess(
            &track(),
            &candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
        );
        assert_eq!(wrong_version.dimensions.version, Comparison::Conflict);
        assert_eq!(wrong_version.action, MatchAction::Reject);
    }

    #[test]
    fn structured_single_artist_credit_keeps_and_inside_the_artist_name() {
        let mut request = track();
        request.artist = "The Bulgarian State Radio and Television Female Vocal Choir".into();
        request.provenance = json!({
            "artistCredits":[{
                "name":"The Bulgarian State Radio and Television Female Vocal Choir",
                "role":"artist credit",
                "artist":{"id":"80fb9c75-af15-4a6b-9528-715f9ef4ebea"}
            }]
        });
        let requested = requested_credit_parts_for_track(&request, &request.artist, &[]);
        assert_eq!(
            requested,
            vec!["The Bulgarian State Radio and Television Female Vocal Choir".to_owned()]
        );
        let mut candidate = cand();
        candidate.source_metadata.as_mut().unwrap()["artists"] =
            json!(["Bulgarian State Television Female Choir"]);
        let evidence = compare_prepared(&prepare(&request, &candidate));
        assert_eq!(
            evidence.missing_performers,
            vec!["the bulgarian state radio and television female vocal choir".to_owned()]
        );
        assert_eq!(
            evidence.extra_performers,
            vec!["bulgarian state television female choir".to_owned()]
        );
        assert_eq!(evidence.dimensions.artists, Comparison::Conflict);
    }
    #[test]
    fn null_artist_arrays_allow_independent_caption_prefix_evidence() {
        let c = Candidate {
            provider: "youtube".into(),
            title: "Main Artist - Song".into(),
            duration_seconds: Some(200.),
            source_metadata: Some(
                json!({"provider":"youtube","track":"Song","artists":null,"artistNames":null,"duration":200.}),
            ),
            ..Candidate::default()
        };
        let assessment = assess(&track(), &c, MatchLevel::Balanced, MatchStage::Resolved);
        assert_eq!(assessment.dimensions.artists, Comparison::Agree);
        assert_eq!(assessment.action, MatchAction::Accept);
    }

    #[test]
    fn contradictory_or_malformed_artist_arrays_cannot_be_replaced_by_a_caption() {
        let request = Track {
            title: "Song".into(),
            artist: "Main Artist".into(),
            duration_seconds: Some(200.),
            ..Track::default()
        };
        for fields in [
            json!({"artists":["Main Artist"],"artistNames":["Wrong Artist"]}),
            json!({"artists":["Wrong Artist"],"artistNames":["Main Artist"]}),
            json!({"artists":["Main Artist"],"artistNames":7}),
            json!({"artists":"malformed","artistNames":["Main Artist"]}),
            json!({"artists":["Main Artist"],"artistNames":[{"name":"Main Artist","role":7}]}),
            json!({"artists":["Main Artist"],"artistNames":[{"name":"Main Artist","role":"unrecognized role"}]}),
        ] {
            for title in ["Song", "Main Artist - Song"] {
                let mut metadata = fields.clone();
                metadata["provider"] = json!("youtube");
                metadata["track"] = json!("Song");
                let candidate = Candidate {
                    provider: "youtube".into(),
                    id: "youtube:contradictory-credits".into(),
                    title: title.into(),
                    duration_seconds: Some(200.),
                    source_metadata: Some(metadata),
                    ..Candidate::default()
                };
                for stage in [MatchStage::Search, MatchStage::Resolved] {
                    for level in [
                        MatchLevel::Exact,
                        MatchLevel::Balanced,
                        MatchLevel::Flexible,
                    ] {
                        let assessment = assess(&request, &candidate, level, stage);
                        assert_eq!(
                            assessment.dimensions.artists,
                            Comparison::Unknown,
                            "{assessment:?}"
                        );
                        assert_eq!(
                            assessment.action,
                            if stage == MatchStage::Search {
                                MatchAction::Inspect
                            } else {
                                MatchAction::Enrich
                            },
                            "{assessment:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn artist_array_order_and_same_person_multiple_roles_preserve_valid_evidence() {
        for (requested, fields) in [
            (
                vec!["Main Artist"],
                json!({"artists":[{"name":"Main Artist","role":"artist"}],"artistNames":[{"name":"Main Artist","role":"composer"}]}),
            ),
            (
                vec!["Main Artist"],
                json!({"artists":[{"name":"Main Artist","role":"composer"}],"artistNames":[{"name":"Main Artist","role":"artist"}]}),
            ),
            (
                vec!["Main Artist", "Guest"],
                json!({"artists":["Main Artist","Guest"],"artistNames":["Guest","Main Artist"]}),
            ),
        ] {
            let request = Track {
                title: "Song".into(),
                artist: requested.join(", "),
                duration_seconds: Some(200.),
                provenance: json!({"artistCredits":requested.iter().map(|name| json!({"name":name,"role":"artist"})).collect::<Vec<_>>()}),
                ..Track::default()
            };
            let mut metadata = fields;
            metadata["track"] = json!("Song");
            let candidate = Candidate {
                provider: "youtube".into(),
                title: "Song".into(),
                duration_seconds: Some(200.),
                source_metadata: Some(metadata),
                ..Candidate::default()
            };
            let mut baseline = candidate.clone();
            baseline.source_metadata = Some(json!({"track":"Song","artists":requested}));
            for stage in [MatchStage::Search, MatchStage::Resolved] {
                for level in [
                    MatchLevel::Exact,
                    MatchLevel::Balanced,
                    MatchLevel::Flexible,
                ] {
                    let assessment = assess(&request, &candidate, level, stage);
                    let expected = assess(&request, &baseline, level, stage);
                    assert_eq!(
                        assessment.dimensions.artists,
                        Comparison::Agree,
                        "{assessment:?}"
                    );
                    assert_eq!(assessment.action, expected.action, "{assessment:?}");
                    assert_eq!(
                        assessment.relationship, expected.relationship,
                        "{assessment:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn empty_artist_arrays_fall_through_to_other_valid_artist_fields() {
        let mut candidates = Vec::new();
        for mut metadata in [
            json!({"provider":"youtube","track":"Song","duration":200.,"artist":"Main Artist"}),
            json!({"provider":"youtube","track":"Song","duration":200.,"artists":null,"artistNames":null,"artist":"Main Artist"}),
            json!({"provider":"youtube","track":"Song","duration":200.,"artists":[],"artistNames":[],"artist":"Main Artist"}),
            json!({"provider":"youtube","track":"Song","duration":200.,"artists":[],"artistNames":["Main Artist"]}),
            json!({"provider":"youtube","track":"Song","duration":200.,"artists":["Main Artist"],"artistNames":[]}),
        ] {
            // The input fields intentionally cover missing, null, empty and
            // alternate-array cases; each yields the same positive credit.
            metadata["sourceMetadataOrigin"] = json!("ytDlpFullInfo");
            candidates.push(Candidate {
                provider: "youtube".into(),
                id: "youtube:artist-fields".into(),
                title: "Song".into(),
                duration_seconds: Some(200.),
                source_metadata: Some(metadata),
                ..Candidate::default()
            });
        }

        for candidate in candidates {
            for stage in [MatchStage::Search, MatchStage::Resolved] {
                for level in [
                    MatchLevel::Exact,
                    MatchLevel::Balanced,
                    MatchLevel::Flexible,
                ] {
                    let assessment = assess(&track(), &candidate, level, stage);
                    assert_eq!(
                        assessment.dimensions.artists,
                        Comparison::Agree,
                        "{assessment:?}"
                    );
                    assert_eq!(
                        assessment.relationship,
                        MatchRelationship::Exact,
                        "{assessment:?}"
                    );
                    assert_eq!(
                        assessment.action,
                        if stage == MatchStage::Search {
                            MatchAction::Inspect
                        } else {
                            MatchAction::Accept
                        },
                        "{assessment:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn malformed_artist_arrays_block_fallback_but_empty_arrays_do_not_hide_conflicts() {
        let malformed = [
            json!("not-an-array"),
            json!([""]),
            json!([{"unexpected":"shape"}]),
            json!([null]),
            json!([42]),
        ];
        for artists in malformed {
            let candidate = Candidate {
                provider: "youtube".into(),
                title: "Song".into(),
                duration_seconds: Some(200.),
                source_metadata: Some(json!({
                    "provider":"youtube",
                    "track":"Song",
                    "duration":200.,
                    "artists":artists,
                    "artistNames":["Main Artist"],
                    "artist":"Main Artist"
                })),
                ..Candidate::default()
            };
            for stage in [MatchStage::Search, MatchStage::Resolved] {
                for level in [
                    MatchLevel::Exact,
                    MatchLevel::Balanced,
                    MatchLevel::Flexible,
                ] {
                    let assessment = assess(&track(), &candidate, level, stage);
                    assert_eq!(
                        assessment.dimensions.artists,
                        Comparison::Unknown,
                        "{assessment:?}"
                    );
                    assert_eq!(
                        assessment.action,
                        if stage == MatchStage::Search {
                            MatchAction::Inspect
                        } else {
                            MatchAction::Enrich
                        },
                        "{assessment:?}"
                    );
                }
            }
        }

        let no_artist_evidence = Candidate {
            provider: "youtube".into(),
            title: "Song".into(),
            duration_seconds: Some(200.),
            source_metadata: Some(json!({
                "provider":"youtube",
                "track":"Song",
                "duration":200.,
                "artists":[],
                "artistNames":[]
            })),
            ..Candidate::default()
        };
        for stage in [MatchStage::Search, MatchStage::Resolved] {
            for level in [
                MatchLevel::Exact,
                MatchLevel::Balanced,
                MatchLevel::Flexible,
            ] {
                let assessment = assess(&track(), &no_artist_evidence, level, stage);
                assert_eq!(
                    assessment.dimensions.artists,
                    Comparison::Unknown,
                    "{assessment:?}"
                );
                assert_eq!(
                    assessment.action,
                    if stage == MatchStage::Search {
                        MatchAction::Inspect
                    } else {
                        MatchAction::Enrich
                    },
                    "{assessment:?}"
                );
            }
        }

        let mut conflicting = cand();
        let metadata = conflicting.source_metadata.as_mut().unwrap();
        metadata["artists"] = json!([]);
        metadata["artistNames"] = json!(["Wrong Artist"]);
        metadata["artist"] = json!("Main Artist");
        for stage in [MatchStage::Search, MatchStage::Resolved] {
            for level in [
                MatchLevel::Exact,
                MatchLevel::Balanced,
                MatchLevel::Flexible,
            ] {
                let assessment = assess(&track(), &conflicting, level, stage);
                assert_eq!(
                    assessment.dimensions.artists,
                    Comparison::Conflict,
                    "{assessment:?}"
                );
                assert_eq!(assessment.action, MatchAction::Reject, "{assessment:?}");
            }
        }
    }

    #[test]
    fn empty_artist_arrays_do_not_weaken_guest_version_or_isrc_conflicts() {
        let request = Track {
            title: "Song feat. Guest One".into(),
            ..track()
        };
        let mut wrong_guest = Candidate {
            provider: "youtube".into(),
            title: "Song feat. Wrong Guest".into(),
            duration_seconds: Some(200.),
            source_metadata: Some(json!({
                "provider":"youtube",
                "track":"Song feat. Wrong Guest",
                "artists":[],
                "artist":"Main Artist",
                "duration":200.
            })),
            ..Candidate::default()
        };
        wrong_guest.id = "youtube:guest-conflict".into();
        let guest_assessment = assess(
            &request,
            &wrong_guest,
            MatchLevel::Flexible,
            MatchStage::Resolved,
        );
        assert_eq!(
            guest_assessment.dimensions.guests,
            Comparison::Conflict,
            "{guest_assessment:?}"
        );
        assert_eq!(
            guest_assessment.action,
            MatchAction::Reject,
            "{guest_assessment:?}"
        );

        let mut wrong_version = cand();
        wrong_version.source_metadata.as_mut().unwrap()["artists"] = json!([]);
        wrong_version.source_metadata.as_mut().unwrap()["artist"] = json!("Main Artist");
        wrong_version.source_metadata.as_mut().unwrap()["track"] = json!("Song (Radio Edit)");
        let version_request = Track {
            version: Some("Extended Mix".into()),
            ..track()
        };
        let version_assessment = assess(
            &version_request,
            &wrong_version,
            MatchLevel::Flexible,
            MatchStage::Resolved,
        );
        assert_eq!(
            version_assessment.dimensions.version,
            Comparison::Conflict,
            "{version_assessment:?}"
        );
        assert_eq!(
            version_assessment.action,
            MatchAction::Reject,
            "{version_assessment:?}"
        );

        let mut wrong_isrc = cand();
        wrong_isrc.source_metadata.as_mut().unwrap()["artists"] = json!([]);
        wrong_isrc.source_metadata.as_mut().unwrap()["artist"] = json!("Main Artist");
        wrong_isrc.source_metadata.as_mut().unwrap()["isrc"] = json!("USZZZ2600001");
        let isrc_assessment = assess(
            &track(),
            &wrong_isrc,
            MatchLevel::Flexible,
            MatchStage::Resolved,
        );
        assert_eq!(
            isrc_assessment.dimensions.isrc,
            Comparison::Conflict,
            "{isrc_assessment:?}"
        );
        assert_eq!(
            isrc_assessment.action,
            MatchAction::Reject,
            "{isrc_assessment:?}"
        );
    }
    #[test]
    fn flexible_enriches_when_requested_version_evidence_is_missing() {
        let mut t = track();
        t.duration_seconds = None;
        t.version = Some("Live Remix".into());
        let c = Candidate {
            provider: "youtube".into(),
            title: "Main Artist - Song".into(),
            duration_seconds: Some(200.),
            source_metadata: Some(
                json!({"provider":"youtube","track":"Song","artists":null,"artistNames":null,"duration":200.}),
            ),
            ..Candidate::default()
        };
        let balanced = assess(&t, &c, MatchLevel::Balanced, MatchStage::Resolved);
        assert_eq!(balanced.action, MatchAction::Enrich);
        assert_eq!(balanced.relationship, MatchRelationship::Unresolved);
        let flexible = assess(&t, &c, MatchLevel::Flexible, MatchStage::Resolved);
        assert_eq!(flexible.action, MatchAction::Enrich);
        // Without a request runtime and without complete credits or an
        // identifier, Flexible has no more evidence than Strict.
        assert_eq!(flexible.relationship, MatchRelationship::Unresolved);
        assert_eq!(flexible.dimensions.version, Comparison::Unknown);
        let mut allowed = FlexibleMatchingOptions::default();
        allowed.allow_unknown_length = true;
        let flexible =
            assess_with_options(&t, &c, MatchLevel::Flexible, MatchStage::Resolved, &allowed);
        assert_eq!(flexible.action, MatchAction::Enrich);
        assert_eq!(flexible.relationship, MatchRelationship::Probable);
    }

    #[test]
    fn explicit_full_album_metadata_blocks_track_substitutions_but_preserves_exact_requests() {
        let request = Track {
            title: "Song".into(),
            artist: "Main Artist".into(),
            duration_seconds: None,
            ..Track::default()
        };
        let album_candidate = Candidate {
            provider: "youtube".into(),
            id: "youtube:album-video".into(),
            title: "Song".into(),
            duration_seconds: Some(3_600.0),
            source_metadata: Some(json!({
                "provider":"youtube",
                "resolvedProviderId":"album-video",
                "sourceMetadataOrigin":"ytDlpFullInfo",
                "track":"Song",
                "catalogTitle":"Song",
                "artistNames":["Main Artist"],
                "duration":3600.0,
                "isFullAlbum":true
            })),
            ..Candidate::default()
        };
        for stage in [MatchStage::Search, MatchStage::Resolved] {
            for level in [
                MatchLevel::Exact,
                MatchLevel::Balanced,
                MatchLevel::Flexible,
            ] {
                let assessment = assess(&request, &album_candidate, level, stage);
                assert_eq!(
                    assessment.action,
                    MatchAction::Reject,
                    "{stage:?}/{level:?}: {assessment:?}"
                );
                assert!(assessment.reasons.contains(&MatchReason::FullAlbumContent));
            }
        }

        // A user explicitly requesting a long-form object can still select it.
        // (Its runtime is known: a missing request runtime alone is not
        // Flexible evidence without complete credits or an identifier.)
        let long_form_request = Track {
            title: "Song Full Album".into(),
            duration_seconds: Some(3_600.0),
            ..request.clone()
        };
        let long_form = Candidate {
            title: "Song Full Album".into(),
            source_metadata: Some(json!({
                "provider":"youtube",
                "resolvedProviderId":"album-video",
                "sourceMetadataOrigin":"ytDlpFullInfo",
                "track":"Song Full Album",
                "catalogTitle":"Song Full Album",
                "artistNames":["Main Artist"],
                "duration":3600.0,
                "isFullAlbum":true
            })),
            ..album_candidate.clone()
        };
        let requested_long_form = assess(
            &long_form_request,
            &long_form,
            MatchLevel::Flexible,
            MatchStage::Resolved,
        );
        assert_eq!(
            requested_long_form.action,
            MatchAction::Accept,
            "{requested_long_form:?}"
        );
        assert!(!requested_long_form
            .reasons
            .contains(&MatchReason::FullAlbumContent));

        // Likewise, this guard does not replace an explicitly locked exact video.
        let locked_request = Track {
            provider: "youtube".into(),
            provider_id: "album-video".into(),
            provenance: json!({"explicitSourceLock":true}),
            duration_seconds: Some(3_600.0),
            ..request.clone()
        };
        let exact_locked = assess(
            &locked_request,
            &album_candidate,
            MatchLevel::Flexible,
            MatchStage::Resolved,
        );
        assert_eq!(exact_locked.action, MatchAction::Accept, "{exact_locked:?}");
        assert!(!exact_locked
            .reasons
            .contains(&MatchReason::FullAlbumContent));

        let automatic_browser_import = Track {
            provider: "youtube".into(),
            provider_id: "album-video".into(),
            provenance: json!({
                "browserImport":true,
                "captureProvider":"youtube",
                "playbackMode":"source"
            }),
            ..request.clone()
        };
        let not_manually_locked = assess(
            &automatic_browser_import,
            &album_candidate,
            MatchLevel::Flexible,
            MatchStage::Resolved,
        );
        assert_eq!(
            not_manually_locked.action,
            MatchAction::Reject,
            "{not_manually_locked:?}"
        );
        assert!(not_manually_locked
            .reasons
            .contains(&MatchReason::FullAlbumContent));

        let mut mismatched_marker = album_candidate.clone();
        mismatched_marker.source_metadata.as_mut().unwrap()["resolvedProviderId"] =
            json!("different-video");
        let unbound_marker = assess(
            &request,
            &mismatched_marker,
            MatchLevel::Flexible,
            MatchStage::Resolved,
        );
        assert!(!unbound_marker
            .reasons
            .contains(&MatchReason::FullAlbumContent));

        // Titles alone are not trusted as aggregate metadata; Medley can be
        // part of an ordinary named recording without triggering this guard.
        let medley_track = Track {
            title: "Medley".into(),
            ..request.clone()
        };
        let mut named_medley = album_candidate;
        named_medley.title = "Medley".into();
        named_medley.source_metadata.as_mut().unwrap()["track"] = json!("Medley");
        named_medley.source_metadata.as_mut().unwrap()["catalogTitle"] = json!("Medley");
        named_medley.source_metadata.as_mut().unwrap()["isFullAlbum"] = json!(false);
        let named_recording = assess(
            &medley_track,
            &named_medley,
            MatchLevel::Flexible,
            MatchStage::Resolved,
        );
        assert!(!named_recording
            .reasons
            .contains(&MatchReason::FullAlbumContent));

        // Flexible performance permission does not let an explicit album
        // marker turn an individual track request into a long-form match.
        let mut mismatched_runtime = request.clone();
        mismatched_runtime.duration_seconds = Some(240.0);
        let album_with_duration = assess(
            &mismatched_runtime,
            &long_form,
            MatchLevel::Flexible,
            MatchStage::Resolved,
        );
        assert_eq!(
            album_with_duration.action,
            MatchAction::Reject,
            "{album_with_duration:?}"
        );
    }
    #[test]
    fn flexible_tolerates_moderate_runtime_differences_as_probable() {
        let t = track();
        let mut c = cand();
        c.duration_seconds = Some(220.);
        c.source_metadata.as_mut().unwrap()["duration"] = json!(220.);
        c.source_metadata.as_mut().unwrap()["isrc"] = Value::Null;
        let balanced = assess(&t, &c, MatchLevel::Balanced, MatchStage::Resolved);
        assert_eq!(balanced.action, MatchAction::Reject);
        let flexible = assess(&t, &c, MatchLevel::Flexible, MatchStage::Resolved);
        assert_eq!(flexible.action, MatchAction::Accept);
        assert_eq!(flexible.relationship, MatchRelationship::Probable);
        assert_eq!(flexible.dimensions.runtime, Comparison::Conflict);
    }
    #[test]
    fn canonical_caption_prefix_keeps_artist_credit_and_strips_guest_trailer() {
        let mut t = track();
        t.artist = "Ali Farka Touré".into();
        t.title = "Diaraby (w/ Ry Cooder)".into();
        t.duration_seconds = Some(446.826);
        let c = Candidate {
            provider: "spotify".into(),
            title: "Ali Farka Touré, Ry Cooder - Diaraby - with Ry Cooder".into(),
            duration_seconds: Some(446.826),
            source_metadata: Some(
                json!({"provider":"spotify","catalog":true,"catalogTitle":"Ali Farka Touré, Ry Cooder - Diaraby - with Ry Cooder","artistNames":["Ali Farka Touré","Ry Cooder"],"artistCount":2,"duration":446.826}),
            ),
            ..Candidate::default()
        };
        for level in [
            MatchLevel::Exact,
            MatchLevel::Balanced,
            MatchLevel::Flexible,
        ] {
            assert_eq!(
                assess(&t, &c, level, MatchStage::Resolved).relationship,
                MatchRelationship::Exact
            );
        }
    }
    #[test]
    fn unrequested_live_mix_is_rejected_and_caption_prefix_is_not_uploader_evidence() {
        let mut c = cand();
        c.source_metadata.as_mut().unwrap()["track"] = json!("Song (Live)");
        assert_eq!(
            assess(&track(), &c, MatchLevel::Balanced, MatchStage::Resolved).action,
            MatchAction::Reject
        );
        let mut c = cand();
        c.source_metadata = None;
        c.title = "Wrong Artist - Song".into();
        c.uploader = Some("Main Artist".into());
        assert_eq!(
            assess(&track(), &c, MatchLevel::Balanced, MatchStage::Resolved).action,
            MatchAction::Enrich
        );
    }
    #[test]
    fn wrong_isrc_and_mix_and_artist_are_hard_conflicts() {
        let mut c = cand();
        c.source_metadata.as_mut().unwrap()["isrc"] = json!("USZZZ2600001");
        assert_eq!(
            assess(&track(), &c, MatchLevel::Flexible, MatchStage::Resolved).action,
            MatchAction::Reject
        );
        let mut c = cand();
        c.source_metadata.as_mut().unwrap()["track"] = json!("Song (Radio Edit)");
        let mut t = track();
        t.version = Some("Extended Mix".into());
        assert_eq!(
            assess(&t, &c, MatchLevel::Balanced, MatchStage::Resolved).action,
            MatchAction::Reject
        );
    }
    #[test]
    fn live_alternative_requires_song_and_artist_link() {
        let mut t = track();
        t.provenance = json!({"workIds":["work-1"]});
        let mut c = cand();
        c.source_metadata.as_mut().unwrap()["track"] = json!("Song (Live)");
        c.source_metadata.as_mut().unwrap()["isrc"] = Value::Null;
        c.source_metadata.as_mut().unwrap()["workId"] = json!("work-1");
        let options = FlexibleMatchingOptions {
            allow_other_performances: true,
            ..Default::default()
        };
        assert_eq!(
            assess(&t, &c, MatchLevel::Flexible, MatchStage::Resolved).action,
            MatchAction::Reject
        );
        let a = assess_with_options(&t, &c, MatchLevel::Flexible, MatchStage::Resolved, &options);
        assert_eq!(a.relationship, MatchRelationship::Alternative);
        c.source_metadata.as_mut().unwrap()["workId"] = json!("other-work");
        assert_eq!(
            assess_with_options(&t, &c, MatchLevel::Flexible, MatchStage::Resolved, &options)
                .relationship,
            MatchRelationship::Alternative
        );
        c.source_metadata
            .as_mut()
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("workId");
        c.source_metadata.as_mut().unwrap()["isrc"] = json!("USZZZ2600001");
        let alternative =
            assess_with_options(&t, &c, MatchLevel::Flexible, MatchStage::Resolved, &options);
        assert_eq!(alternative.relationship, MatchRelationship::Alternative);
        assert_eq!(alternative.action, MatchAction::Accept);
        c.source_metadata.as_mut().unwrap()["artists"] = json!(["Different Artist"]);
        assert_eq!(
            assess_with_options(&t, &c, MatchLevel::Flexible, MatchStage::Resolved, &options)
                .action,
            MatchAction::Reject
        );
    }
    #[test]
    fn work_context_roles_do_not_replace_artist_and_topic_binding_does_not_trust_uploader() {
        let mut t = track();
        t.artist = "Composer Name".into();
        t.provenance =
            json!({"recordingRelations":[{"type":"composer","artist":{"name":"Composer Name"}}]});
        let mut c = cand();
        c.source_metadata = Some(
            json!({"catalogTitle":"Song","artists":["Performer"],"channel":"Performer - Topic"}),
        );
        assert_eq!(
            assess(&t, &c, MatchLevel::Balanced, MatchStage::Resolved).action,
            MatchAction::Reject
        );
    }
    #[test]
    fn classical_composer_credit_does_not_substitute_for_performer() {
        let mut t = track();
        t.artist = "Composer Name".into();
        let mut c = cand();
        c.source_metadata = Some(
            json!({"catalogTitle":"Song","artists":[{"name":"Performer Name","role":"performer"},{"name":"Composer Name","role":"composer"}],"artistCount":2}),
        );
        assert_eq!(
            assess(&t, &c, MatchLevel::Balanced, MatchStage::Resolved).action,
            MatchAction::Reject
        );
    }
    #[test]
    fn flexible_missing_secondary_credit_is_allowed_but_known_wrong_guest_is_rejected() {
        let mut t = track();
        t.title = "Song (feat. Guest)".into();
        let mut c = cand();
        c.source_metadata.as_mut().unwrap()["artists"] = json!(["Main Artist"]);
        let partial = assess(&t, &c, MatchLevel::Flexible, MatchStage::Resolved);
        assert_eq!(partial.action, MatchAction::Accept);
        c.source_metadata.as_mut().unwrap()["artists"] = json!(["Main Artist", "Other Guest"]);
        assert_eq!(
            assess(&t, &c, MatchLevel::Flexible, MatchStage::Resolved).action,
            MatchAction::Reject
        );
    }
    #[test]
    fn unknown_artist_evidence_at_resolution_requests_enrichment() {
        let mut c = cand();
        c.source_metadata = Some(json!({"catalogTitle":"Song"}));
        c.uploader = Some("Main Artist".into());
        let a = assess(&track(), &c, MatchLevel::Balanced, MatchStage::Resolved);
        assert_eq!(a.relationship, MatchRelationship::Unresolved);
        assert_eq!(a.action, MatchAction::Enrich);
    }
    #[test]
    fn flexible_variant_allows_duration_and_isrc_differences_but_rejects_preview_and_restricted() {
        let mut t = track();
        let mut c = cand();
        c.source_metadata.as_mut().unwrap()["track"] = json!("Song (Live)");
        c.duration_seconds = Some(260.);
        c.source_metadata.as_mut().unwrap()["duration"] = json!(260.);
        c.source_metadata.as_mut().unwrap()["isrc"] = json!("USZZZ2600001");
        assert_eq!(
            assess(&t, &c, MatchLevel::Flexible, MatchStage::Resolved).action,
            MatchAction::Reject
        );
        let options = FlexibleMatchingOptions {
            allow_other_performances: true,
            allow_different_lengths: true,
            max_longer_by_seconds: 60,
            ..Default::default()
        };
        // A long alternative must be a bound, complete catalog track.
        c.provider = "monochrome".into();
        c.id = "monochrome:123".into();
        c.source_metadata = Some(
            json!({"provider":"monochrome","trackId":"123","catalogTitle":"Song (Live)","artistNames":["Main Artist"],"artistCount":1,"performerCreditsComplete":true,"duration":260.,"isrc":"USZZZ2600001"}),
        );
        assert_eq!(
            assess_with_options(&t, &c, MatchLevel::Flexible, MatchStage::Resolved, &options)
                .action,
            MatchAction::Accept
        );
        c.duration_seconds = Some(20.);
        c.source_metadata.as_mut().unwrap()["duration"] = json!(20.);
        assert_eq!(
            assess_with_options(&t, &c, MatchLevel::Flexible, MatchStage::Resolved, &options)
                .action,
            MatchAction::Reject
        );
        c.duration_seconds = Some(260.);
        c.source_metadata.as_mut().unwrap()["duration"] = json!(260.);
        c.permission = "restricted".into();
        let denied =
            assess_with_options(&t, &c, MatchLevel::Flexible, MatchStage::Resolved, &options);
        assert_eq!(denied.action, MatchAction::Reject);
        assert!(denied.reasons.contains(&MatchReason::PermissionRestricted));
    }

    #[test]
    fn configured_duration_limits_report_missing_runtime_only_when_enabled() {
        let mut request = track();
        request.duration_seconds = None;
        let candidate = cand();
        let options = FlexibleMatchingOptions {
            allow_different_lengths: true,
            ..Default::default()
        };
        let bounded = assess_with_options(
            &request,
            &candidate,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &options,
        );
        assert!(bounded
            .reasons
            .contains(&MatchReason::DurationLimitUnavailable));
        assert!(!bounded
            .reasons
            .contains(&MatchReason::DurationLimitExceeded));
        assert_eq!(
            serde_json::to_value(MatchReason::DurationLimitUnavailable).unwrap(),
            serde_json::json!("durationLimitUnavailable")
        );
        for level in [MatchLevel::Exact, MatchLevel::Balanced] {
            let other =
                assess_with_options(&request, &candidate, level, MatchStage::Resolved, &options);
            assert!(!other
                .reasons
                .contains(&MatchReason::DurationLimitUnavailable));
        }
        let unbounded = assess(
            &request,
            &candidate,
            MatchLevel::Flexible,
            MatchStage::Resolved,
        );
        assert!(!unbounded
            .reasons
            .contains(&MatchReason::DurationLimitUnavailable));
        request.duration_seconds = candidate.duration_seconds;
        let known = assess_with_options(
            &request,
            &candidate,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &options,
        );
        assert!(!known
            .reasons
            .contains(&MatchReason::DurationLimitUnavailable));
    }

    #[test]
    fn an_unrequested_instrumental_or_long_remix_is_not_the_original() {
        let options = FlexibleMatchingOptions {
            allow_other_mixes: true,
            allow_other_performances: true,
            allow_unknown_length: true,
            ..Default::default()
        };
        for (artist, title, length, caption, seconds, credits) in [
            (
                "Mogwai",
                "Underground (feat. Iggy Pop)",
                None,
                "Mogwai, Iggy Pop - Underground (Instrumental)",
                306.,
                vec!["Mogwai", "Iggy Pop"],
            ),
            (
                "Eric Prydz",
                "Opus",
                Some(247.),
                "Eric Prydz - Opus (Pacheco & Dan K Remix)",
                267.,
                vec!["Eric Prydz"],
            ),
        ] {
            let request = Track {
                artist: artist.into(),
                title: title.into(),
                duration_seconds: length,
                ..Track::default()
            };
            let upload = Candidate {
                provider: "youtube".into(),
                id: "youtube:aaaaaaaaaaa".into(),
                title: caption.into(),
                uploader: Some(format!("{artist} - Topic")),
                duration_seconds: Some(seconds),
                source_metadata: Some(
                    json!({"provider":"youtube","track":caption.split_once(" - ").unwrap().1,
                    "artist":credits.join(", "),"artists":credits,"artistCount":credits.len(),"duration":seconds,
                    "sourceMetadataOrigin":"ytDlpFullInfo","resolvedProviderId":"aaaaaaaaaaa"}),
                ),
                ..Candidate::default()
            };
            for level in [MatchLevel::Balanced, MatchLevel::Flexible] {
                let result =
                    assess_with_options(&request, &upload, level, MatchStage::Resolved, &options);
                assert_ne!(result.action, MatchAction::Accept, "{caption}: {result:?}");
            }
        }
    }

    #[test]
    fn flexible_named_mix_requires_length_opt_in_for_material_runtime_difference() {
        let mut request = track();
        request.version = Some("Tiësto Remix".into());
        request.duration_seconds = Some(196.0);
        request.isrc = None;
        let mut candidate = cand();
        candidate.title = "Song (Tiësto Remix)".into();
        candidate.duration_seconds = Some(224.0);
        candidate.source_metadata = Some(json!({
            "catalogTitle":"Song (Tiësto Remix)", "artists":["Main Artist"],
            "artistCount":1, "duration":224.0, "verified":true
        }));
        let off = FlexibleMatchingOptions::default();
        let on = FlexibleMatchingOptions {
            allow_different_lengths: true,
            max_longer_by_seconds: 30,
            ..off
        };
        for stage in [MatchStage::Search, MatchStage::Resolved] {
            assert_eq!(
                assess_with_options(&request, &candidate, MatchLevel::Flexible, stage, &off).action,
                MatchAction::Reject
            );
            assert_ne!(
                assess_with_options(&request, &candidate, MatchLevel::Flexible, stage, &on).action,
                MatchAction::Reject
            );
            let bounded = FlexibleMatchingOptions {
                max_longer_by_seconds: 27,
                ..on
            };
            assert_eq!(
                assess_with_options(&request, &candidate, MatchLevel::Flexible, stage, &bounded)
                    .action,
                MatchAction::Reject
            );
        }
        request.version = Some("Live".into());
        candidate.title = "Song (Live)".into();
        candidate.source_metadata.as_mut().unwrap()["catalogTitle"] = json!("Song (Live)");
        assert_eq!(
            assess_with_options(
                &request,
                &candidate,
                MatchLevel::Flexible,
                MatchStage::Resolved,
                &off
            )
            .action,
            MatchAction::Reject
        );
        request.version = None;
        candidate.title = "Song".into();
        candidate.source_metadata.as_mut().unwrap()["catalogTitle"] = json!("Song");
        assert_ne!(
            assess_with_options(
                &request,
                &candidate,
                MatchLevel::Flexible,
                MatchStage::Resolved,
                &off
            )
            .action,
            MatchAction::Reject
        );
    }

    #[test]
    fn flexible_duration_alternatives_obey_asymmetric_seconds_limits() {
        let request = track();
        let options = FlexibleMatchingOptions {
            allow_other_performances: true,
            allow_different_lengths: true,
            max_shorter_by_seconds: 40,
            max_longer_by_seconds: 45,
            ..Default::default()
        };
        let mut candidate = cand();
        candidate.provider = "monochrome".into();
        candidate.id = "monochrome:duration-bound".into();
        candidate.title = "Song (Live)".into();
        candidate.source_metadata = Some(json!({
            "provider":"monochrome",
            "trackId":"duration-bound",
            "catalogTitle":"Song (Live)",
            "artistNames":["Main Artist"],
            "performerCreditsComplete":true,
            "duration":200.0,
            "isrc":"USABC2600001"
        }));

        // The usual Flexible tolerance for 200 s is 30 s; the configured
        // limits extend it (40 s shorter, 45 s longer) and are hard beyond.
        let lengths_off = FlexibleMatchingOptions {
            allow_different_lengths: false,
            ..options
        };
        for (duration, expected, expected_off) in [
            (160.0, MatchAction::Accept, MatchAction::Reject),
            (159.0, MatchAction::Reject, MatchAction::Reject),
            (189.0, MatchAction::Accept, MatchAction::Accept),
            (245.0, MatchAction::Accept, MatchAction::Reject),
            (246.0, MatchAction::Reject, MatchAction::Reject),
        ] {
            candidate.duration_seconds = Some(duration);
            candidate.source_metadata.as_mut().unwrap()["duration"] = json!(duration);
            for (options, expected) in [(&options, expected), (&lengths_off, expected_off)] {
                assert_eq!(
                    assess_with_options(
                        &request,
                        &candidate,
                        MatchLevel::Flexible,
                        MatchStage::Resolved,
                        options
                    )
                    .action,
                    expected,
                    "candidate runtime {duration} seconds, lengths {}",
                    options.allow_different_lengths
                );
            }
        }

        // Monotonic: limits never narrow the ordinary tolerance. Zero limits
        // still accept what Flexible accepts with the option off.
        let zero_tolerance = FlexibleMatchingOptions {
            max_shorter_by_seconds: 0,
            max_longer_by_seconds: 0,
            ..options
        };
        for duration in [201.0, 189.0, 225.0] {
            candidate.duration_seconds = Some(duration);
            candidate.source_metadata.as_mut().unwrap()["duration"] = json!(duration);
            let zero_assessment = assess_with_options(
                &request,
                &candidate,
                MatchLevel::Flexible,
                MatchStage::Resolved,
                &zero_tolerance,
            );
            let off_assessment = assess_with_options(
                &request,
                &candidate,
                MatchLevel::Flexible,
                MatchStage::Resolved,
                &lengths_off,
            );
            assert_eq!(zero_assessment.action, off_assessment.action, "{duration}");
            assert!(!zero_assessment
                .reasons
                .contains(&MatchReason::DurationLimitExceeded));
        }
        candidate.duration_seconds = Some(240.0);
        candidate.source_metadata.as_mut().unwrap()["duration"] = json!(240.0);
        let exceeded = assess_with_options(
            &request,
            &candidate,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &zero_tolerance,
        );
        assert_eq!(exceeded.action, MatchAction::Reject);
        assert!(exceeded
            .reasons
            .contains(&MatchReason::DurationLimitExceeded));

        candidate.duration_seconds = None;
        candidate
            .source_metadata
            .as_mut()
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("duration");
        assert_ne!(
            assess_with_options(
                &request,
                &candidate,
                MatchLevel::Flexible,
                MatchStage::Resolved,
                &options,
            )
            .action,
            MatchAction::Accept,
            "unknown candidate duration cannot satisfy a configured length alternative"
        );
    }

    #[test]
    fn fresh_restored_edition_substitute_respects_explicit_runtime_bounds_and_guards() {
        let request = Track {
            id: "catalog:musicbrainz:4d654402-6a53-46c5-bf68-26c19e4d0fa9:1:5:1:078741e5-6a67-411e-b071-80ccc96586d2".into(),
            provider: "catalog".into(),
            provider_id: "musicbrainz:4d654402-6a53-46c5-bf68-26c19e4d0fa9:1:5:1:078741e5-6a67-411e-b071-80ccc96586d2".into(),
            title: "Out of Nowhere (Restored Edition '25)".into(),
            artist: "Django Reinhardt & Coleman Hawkins".into(),
            duration_seconds: Some(196.0),
            provenance: json!({
                "catalogProvider":"musicbrainz",
                "recordingId":"078741e5-6a67-411e-b071-80ccc96586d2",
                "artistCredits":[
                    {
                        "artist":{"id":"650bf385-6f6d-4992-a3b9-779d144920a4","provider":"musicbrainz"},
                        "creditedAs":"Django Reinhardt",
                        "joinPhrase":" & ",
                        "name":"Django Reinhardt",
                        "role":"artist credit"
                    },
                    {
                        "artist":{"id":"5c8cb181-38fe-4300-8153-650b2ed0258f","provider":"musicbrainz"},
                        "creditedAs":"Coleman Hawkins",
                        "joinPhrase":"",
                        "name":"Coleman Hawkins",
                        "role":"artist credit"
                    }
                ]
            }),
            ..Track::default()
        };
        let candidate = Candidate {
            provider: "youtube".into(),
            id: "youtube:OutOfNow001".into(),
            title: "Out of Nowhere".into(),
            duration_seconds: Some(200.0),
            source_metadata: Some(json!({
                "provider":"youtube",
                "resolvedProviderId":"OutOfNow001",
                "sourceMetadataOrigin":"ytDlpFullInfo",
                "track":"Out of Nowhere",
                "catalogTitle":"Out of Nowhere",
                "artistNames":["Django Reinhardt","Coleman Hawkins"],
                "duration":200.0
            })),
            ..Candidate::default()
        };
        let options = FlexibleMatchingOptions {
            allow_other_releases: true,
            allow_other_performances: true,
            allow_other_mixes: true,
            allow_different_lengths: true,
            max_longer_by_seconds: 30,
            ..Default::default()
        };

        let positive = assess_with_options(
            &request,
            &candidate,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &options,
        );
        assert_eq!(positive.dimensions.title, Comparison::Agree, "{positive:?}");
        assert_eq!(
            positive.dimensions.artists,
            Comparison::Agree,
            "{positive:?}"
        );
        assert_eq!(
            positive.dimensions.runtime,
            Comparison::Conflict,
            "{positive:?}"
        );
        assert_eq!(
            positive.dimensions.version,
            Comparison::Unknown,
            "{positive:?}"
        );
        assert_eq!(
            positive.relationship,
            MatchRelationship::Alternative,
            "{positive:?}"
        );
        assert_eq!(positive.action, MatchAction::Accept, "{positive:?}");

        let mut too_long = options;
        too_long.max_longer_by_seconds = 3;
        assert_ne!(
            assess_with_options(
                &request,
                &candidate,
                MatchLevel::Flexible,
                MatchStage::Resolved,
                &too_long,
            )
            .action,
            MatchAction::Accept,
            "a four-second delta exceeds the saved three-second bound"
        );
        let mut lengths_disabled = options;
        lengths_disabled.allow_different_lengths = false;
        assert_ne!(
            assess_with_options(
                &request,
                &candidate,
                MatchLevel::Flexible,
                MatchStage::Resolved,
                &lengths_disabled,
            )
            .action,
            MatchAction::Accept,
            "the unspecified-version path cannot bypass the disabled length option"
        );
        for level in [MatchLevel::Exact, MatchLevel::Balanced] {
            assert_ne!(
                assess_with_options(&request, &candidate, level, MatchStage::Resolved, &options,)
                    .action,
                MatchAction::Accept,
                "the saved Flexible alternative does not alter {level:?}"
            );
        }

        let mut wrong_artist = candidate.clone();
        wrong_artist.source_metadata.as_mut().unwrap()["artistNames"] =
            json!(["Different Performer"]);
        let wrong_artist_assessment = assess_with_options(
            &request,
            &wrong_artist,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &options,
        );
        assert_eq!(
            wrong_artist_assessment.dimensions.artists,
            Comparison::Conflict,
            "{wrong_artist_assessment:?}"
        );
        assert_ne!(
            wrong_artist_assessment.action,
            MatchAction::Accept,
            "an unrelated performer must not be admitted by the duration option"
        );

        let mut wrong_source = candidate.clone();
        wrong_source.source_metadata.as_mut().unwrap()["resolvedProviderId"] = json!("Different01");
        assert_ne!(
            assess_with_options(
                &request,
                &wrong_source,
                MatchLevel::Flexible,
                MatchStage::Resolved,
                &options,
            )
            .action,
            MatchAction::Accept,
            "fresh metadata must remain bound to the selected YouTube source"
        );

        let mut wrong_version = candidate.clone();
        wrong_version.title = "Out of Nowhere (Original Version)".into();
        wrong_version.source_metadata.as_mut().unwrap()["track"] =
            json!("Out of Nowhere (Original Version)");
        wrong_version.source_metadata.as_mut().unwrap()["catalogTitle"] =
            json!("Out of Nowhere (Original Version)");
        wrong_version.source_metadata.as_mut().unwrap()["version"] = json!("Original Version");
        let wrong_version_assessment = assess_with_options(
            &request,
            &wrong_version,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &options,
        );
        assert_eq!(
            wrong_version_assessment.dimensions.version,
            Comparison::Conflict,
            "{wrong_version_assessment:?}"
        );
        assert_ne!(
            wrong_version_assessment.action,
            MatchAction::Accept,
            "a known contradictory version must not use the unspecified-version path"
        );

        let mut wrong_isrc_request = request.clone();
        wrong_isrc_request.isrc = Some("USABC2600001".into());
        let mut wrong_isrc = candidate.clone();
        wrong_isrc.source_metadata.as_mut().unwrap()["isrc"] = json!("USXYZ2600002");
        let wrong_isrc_assessment = assess_with_options(
            &wrong_isrc_request,
            &wrong_isrc,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &options,
        );
        assert_eq!(
            wrong_isrc_assessment.dimensions.isrc,
            Comparison::Conflict,
            "{wrong_isrc_assessment:?}"
        );
        assert_ne!(
            wrong_isrc_assessment.action,
            MatchAction::Accept,
            "a conflicting ISRC remains a hard identity guard"
        );

        for artists in [
            json!(["Django Reinhardt"]),
            json!([
                "Django Reinhardt",
                "Coleman Hawkins",
                "Unexpected Performer"
            ]),
        ] {
            let mut incomplete_or_extra = candidate.clone();
            incomplete_or_extra.source_metadata.as_mut().unwrap()["artistNames"] = artists;
            let assessment = assess_with_options(
                &request,
                &incomplete_or_extra,
                MatchLevel::Flexible,
                MatchStage::Resolved,
                &options,
            );
            assert!(
                !assessment
                    .evidence
                    .as_ref()
                    .unwrap()
                    .missing_performers
                    .is_empty()
                    || !assessment
                        .evidence
                        .as_ref()
                        .unwrap()
                        .extra_performers
                        .is_empty(),
                "expected a performer coverage difference: {assessment:?}"
            );
            assert_ne!(
                assessment.action,
                MatchAction::Accept,
                "missing or extra performer evidence must remain outside this exception"
            );
        }
    }

    #[test]
    fn restored_edition_unknown_version_requires_complete_credits_for_selective_release_permission()
    {
        let request = Track {
            id: "catalog:musicbrainz:4d654402-6a53-46c5-bf68-26c19e4d0fa9:1:5:1:078741e5-6a67-411e-b071-80ccc96586d2".into(),
            provider: "catalog".into(),
            provider_id: "musicbrainz:4d654402-6a53-46c5-bf68-26c19e4d0fa9:1:5:1:078741e5-6a67-411e-b071-80ccc96586d2".into(),
            title: "Out of Nowhere (Restored Edition '25)".into(),
            artist: "Django Reinhardt & Coleman Hawkins".into(),
            duration_seconds: Some(196.0),
            provenance: json!({
                "catalogProvider":"musicbrainz",
                "recordingId":"078741e5-6a67-411e-b071-80ccc96586d2",
                "artistCredits":[
                    {"artist":{"id":"650bf385-6f6d-4992-a3b9-779d144920a4","provider":"musicbrainz"},
                     "creditedAs":"Django Reinhardt","joinPhrase":" & ","name":"Django Reinhardt","role":"artist credit"},
                    {"artist":{"id":"5c8cb181-38fe-4300-8153-650b2ed0258f","provider":"musicbrainz"},
                     "creditedAs":"Coleman Hawkins","joinPhrase":"","name":"Coleman Hawkins","role":"artist credit"}
                ]
            }),
            ..Track::default()
        };
        let candidate = Candidate {
            provider: "youtube".into(),
            id: "youtube:OutOfNow001".into(),
            title: "Out of Nowhere".into(),
            duration_seconds: Some(200.0),
            source_metadata: Some(json!({
                "provider":"youtube",
                "resolvedProviderId":"OutOfNow001",
                "sourceMetadataOrigin":"ytDlpFullInfo",
                "track":"Out of Nowhere",
                "catalogTitle":"Out of Nowhere",
                "artistNames":["Django Reinhardt","Coleman Hawkins"],
                "duration":200.0
            })),
            ..Candidate::default()
        };
        let release_only = FlexibleMatchingOptions {
            allow_other_releases: true,
            allow_other_performances: false,
            allow_other_mixes: false,
            allow_other_artists: false,
            allow_different_lengths: true,
            max_longer_by_seconds: 30,
            ..Default::default()
        };
        let selective = assess_with_options(
            &request,
            &candidate,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &release_only,
        );
        assert_eq!(
            selective.dimensions.title,
            Comparison::Agree,
            "{selective:?}"
        );
        assert_eq!(
            selective.dimensions.artists,
            Comparison::Agree,
            "{selective:?}"
        );
        assert_eq!(
            selective.dimensions.runtime,
            Comparison::Conflict,
            "{selective:?}"
        );
        assert_eq!(
            selective.dimensions.version,
            Comparison::Unknown,
            "{selective:?}"
        );
        assert_eq!(selective.action, MatchAction::Enrich, "{selective:?}");
        let evidence = selective.evidence.as_ref().expect("resolved evidence");
        assert!(evidence.missing_performers.is_empty(), "{selective:?}");
        assert!(evidence.extra_performers.is_empty(), "{selective:?}");
        assert!(!evidence.complete_performer_credits, "{selective:?}");

        // The explicit broad all-version policy may accept this source-bound,
        // same-title/same-performer unversioned candidate without asserting
        // that its performer list is complete. This remains an alternative,
        // not proof of the requested restored mastering.
        let all_version_categories = FlexibleMatchingOptions {
            allow_other_performances: true,
            allow_other_mixes: true,
            ..release_only
        };
        let broad = assess_with_options(
            &request,
            &candidate,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &all_version_categories,
        );
        assert_eq!(broad.dimensions.title, Comparison::Agree, "{broad:?}");
        assert_eq!(broad.dimensions.artists, Comparison::Agree, "{broad:?}");
        assert_eq!(broad.dimensions.version, Comparison::Unknown, "{broad:?}");
        assert_eq!(broad.action, MatchAction::Accept, "{broad:?}");
        assert_eq!(
            broad.relationship,
            MatchRelationship::Alternative,
            "{broad:?}"
        );
        assert!(!broad.evidence.as_ref().unwrap().complete_performer_credits);

        // Selective release-only permission can accept an unknown release once
        // the same candidate actually provides complete performer credits.
        let mut complete_candidate = candidate;
        complete_candidate.source_metadata.as_mut().unwrap()["performerCreditsComplete"] =
            json!(true);
        let complete = assess_with_options(
            &request,
            &complete_candidate,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &release_only,
        );
        assert_eq!(complete.action, MatchAction::Accept, "{complete:?}");
        assert_eq!(
            complete.relationship,
            MatchRelationship::Alternative,
            "{complete:?}"
        );
        assert!(
            complete
                .evidence
                .as_ref()
                .unwrap()
                .complete_performer_credits
        );
    }

    #[test]
    fn django_minor_swing_versioned_candidate_preserves_artist_permission_boundary() {
        // Request is the saved MusicBrainz album row for Minor Swing. It has a
        // recording identifier, but the two-name MB artist credit is open
        // world and has no performerCreditsComplete flag.
        let request = Track {
            id: "catalog:musicbrainz:4d654402-6a53-46c5-bf68-26c19e4d0fa9:1:2:1:2e5ce3b7-28b8-4cba-9867-5fc1c7a44d75".into(),
            provider: "catalog".into(),
            provider_id: "musicbrainz:4d654402-6a53-46c5-bf68-26c19e4d0fa9:1:2:1:2e5ce3b7-28b8-4cba-9867-5fc1c7a44d75".into(),
            title: "Minor Swing (Restored Edition '25)".into(),
            artist: "Django Reinhardt & Stéphane Grappelli".into(),
            duration_seconds: Some(195.0),
            provenance: json!({
                "catalogProvider":"musicbrainz",
                "recordingId":"2e5ce3b7-28b8-4cba-9867-5fc1c7a44d75",
                "artistCredits":[
                    {"artist":{"id":"650bf385-6f6d-4992-a3b9-779d144920a4","provider":"musicbrainz"},
                     "creditedAs":"Django Reinhardt","joinPhrase":" & ","name":"Django Reinhardt","role":"artist credit"},
                    {"artist":{"id":"bfc03211-a3a2-4700-8fa3-00968c02c5d0","provider":"musicbrainz"},
                     "creditedAs":"Stéphane Grappelli","joinPhrase":"","name":"Stéphane Grappelli","role":"artist credit"}
                ]
            }),
            ..Track::default()
        };
        // Projection of the retained direct yt-dlp metadata for t_k2OpLnAA4.
        // Its artist array names the requested pair, but no field declares a
        // complete performer-credit set.
        let candidate = Candidate {
            provider: "youtube".into(),
            id: "youtube:t_k2OpLnAA4".into(),
            title: "Minor Swing (Remastered 2020)".into(),
            duration_seconds: Some(196.0),
            source_metadata: Some(json!({
                "provider":"youtube",
                "resolvedProviderId":"t_k2OpLnAA4",
                "sourceMetadataOrigin":"ytDlpFullInfo",
                "track":"Minor Swing (Remastered 2020)",
                "artists":["Django Reinhardt","Stéphane Grappelli"],
                "artistCount":2,
                "duration":196.0,
                "album":"Nuages"
            })),
            ..Candidate::default()
        };
        let options = FlexibleMatchingOptions {
            allow_other_releases: true,
            allow_other_performances: true,
            allow_other_mixes: true,
            allow_other_artists: false,
            allow_different_lengths: true,
            max_shorter_by_seconds: 12,
            max_longer_by_seconds: 45,
            ..Default::default()
        };

        let unclosed = assess_with_options(
            &request,
            &candidate,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &options,
        );
        assert_eq!(unclosed.dimensions.title, Comparison::Agree, "{unclosed:?}");
        assert_eq!(
            unclosed.dimensions.artists,
            Comparison::Agree,
            "{unclosed:?}"
        );
        assert_eq!(
            unclosed.dimensions.runtime,
            Comparison::Agree,
            "{unclosed:?}"
        );
        assert_eq!(
            unclosed.dimensions.version,
            Comparison::Conflict,
            "{unclosed:?}"
        );
        assert!(
            !unclosed
                .evidence
                .as_ref()
                .unwrap()
                .complete_performer_credits
        );
        assert_eq!(
            unclosed.action,
            MatchAction::Accept,
            "a known release-only alternative uses the same fresh source-ID and identity guards"
        );
        assert_eq!(
            unclosed.alternative_kind,
            Some(AlternativeKind::Release),
            "{unclosed:?}"
        );

        let release_only_options = FlexibleMatchingOptions {
            allow_other_performances: false,
            allow_other_mixes: false,
            ..options
        };
        let release_only_positive = assess_with_options(
            &request,
            &candidate,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &release_only_options,
        );
        assert_eq!(
            release_only_positive.action,
            MatchAction::Accept,
            "release permission alone is sufficient: {release_only_positive:?}"
        );

        let release_disabled = FlexibleMatchingOptions {
            allow_other_releases: false,
            ..options
        };
        assert_eq!(
            assess_with_options(
                &request,
                &candidate,
                MatchLevel::Flexible,
                MatchStage::Resolved,
                &release_disabled,
            )
            .action,
            MatchAction::Reject
        );
        for level in [MatchLevel::Exact, MatchLevel::Balanced] {
            assert_eq!(
                assess_with_options(&request, &candidate, level, MatchStage::Resolved, &options,)
                    .action,
                MatchAction::Reject,
                "the Flexible release exception must not affect {level:?}"
            );
        }

        // A flat search result may reach extraction, but cannot use the
        // resolved acceptance proof without fresh metadata tied to its ID.
        let mut flat_search = candidate.clone();
        flat_search.title = "Minor Swing (Remastered 2020)".into();
        flat_search.duration_seconds = Some(193.0);
        flat_search.source_metadata = Some(json!({
            "provider":"youtube",
            "resolvedProviderId":"t_k2OpLnAA4",
            "sourceMetadataOrigin":"ytDlpSearchResult",
            "track":"Minor Swing (Remastered 2020)",
            "duration":193.0
        }));
        let search_action = assess_with_options(
            &request,
            &flat_search,
            MatchLevel::Flexible,
            MatchStage::Search,
            &release_only_options,
        )
        .action;
        assert_eq!(search_action, MatchAction::Inspect);
        assert_ne!(
            assess_with_options(
                &request,
                &flat_search,
                MatchLevel::Flexible,
                MatchStage::Resolved,
                &release_only_options,
            )
            .action,
            MatchAction::Accept
        );

        // With the same projected metadata and no explicit version string,
        // the all-category Flexible path accepts the bounded unversioned
        // substitute. Preserve this asymmetry as observed behavior: the
        // known Remastered 2020 label is a version conflict and cannot take
        // that unspecified-version route without complete credits or an exact
        // recording binding.
        let mut unspecified = candidate.clone();
        unspecified.title = "Minor Swing".into();
        unspecified.source_metadata.as_mut().unwrap()["track"] = json!("Minor Swing");
        let accepted_unspecified = assess_with_options(
            &request,
            &unspecified,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &options,
        );
        assert_eq!(
            accepted_unspecified.dimensions.title,
            Comparison::Agree,
            "{accepted_unspecified:?}"
        );
        assert_eq!(
            accepted_unspecified.dimensions.artists,
            Comparison::Agree,
            "{accepted_unspecified:?}"
        );
        assert_eq!(
            accepted_unspecified.dimensions.runtime,
            Comparison::Agree,
            "{accepted_unspecified:?}"
        );
        assert_eq!(
            accepted_unspecified.dimensions.version,
            Comparison::Unknown,
            "{accepted_unspecified:?}"
        );
        assert_eq!(
            accepted_unspecified.action,
            MatchAction::Accept,
            "{accepted_unspecified:?}"
        );

        let mut wrong_artist = candidate.clone();
        wrong_artist.source_metadata.as_mut().unwrap()["artists"] = json!(["Different Artist"]);
        assert_eq!(
            assess_with_options(
                &request,
                &wrong_artist,
                MatchLevel::Flexible,
                MatchStage::Resolved,
                &options
            )
            .action,
            MatchAction::Reject
        );

        let mut wrong_source_id = candidate.clone();
        wrong_source_id.source_metadata.as_mut().unwrap()["resolvedProviderId"] =
            json!("different-video-id");
        let mut wrong_origin = candidate.clone();
        wrong_origin.source_metadata.as_mut().unwrap()["sourceMetadataOrigin"] =
            json!("userSuppliedMetadata");
        let mut composer_only = candidate.clone();
        composer_only.source_metadata.as_mut().unwrap()["artists"] = json!([
            {"name":"Django Reinhardt","role":"composer"},
            {"name":"Stéphane Grappelli","role":"composer"}
        ]);
        let mut extra_ensemble = candidate.clone();
        extra_ensemble.source_metadata.as_mut().unwrap()["artists"] = json!([
            "Django Reinhardt",
            "Stéphane Grappelli",
            "The Quintet of the Hot Club of France"
        ]);
        let mut wrong_isrc_request = request.clone();
        wrong_isrc_request.isrc = Some("USABC2600001".into());
        let mut wrong_isrc = candidate.clone();
        wrong_isrc.source_metadata.as_mut().unwrap()["isrc"] = json!("USXYZ2600002");
        let mut missing_duration = candidate.clone();
        missing_duration.duration_seconds = None;
        missing_duration.source_metadata.as_mut().unwrap()["duration"] = Value::Null;
        let mut over_runtime_cap = candidate.clone();
        over_runtime_cap.duration_seconds = Some(241.0);
        over_runtime_cap.source_metadata.as_mut().unwrap()["duration"] = json!(241.0);
        let bounded = FlexibleMatchingOptions {
            allow_different_lengths: true,
            max_shorter_by_seconds: 12,
            max_longer_by_seconds: 0,
            ..release_only_options
        };
        let mut unknown_release = candidate.clone();
        unknown_release.title = "Minor Swing (Alternate Take)".into();
        unknown_release.source_metadata.as_mut().unwrap()["track"] =
            json!("Minor Swing (Alternate Take)");
        let mut compound_live = candidate.clone();
        compound_live.title = "Minor Swing (Live Remastered 2020)".into();
        compound_live.source_metadata.as_mut().unwrap()["track"] =
            json!("Minor Swing (Live Remastered 2020)");
        let mut compound_remix = candidate.clone();
        compound_remix.title = "Minor Swing (Remix Remastered 2020)".into();
        compound_remix.source_metadata.as_mut().unwrap()["track"] =
            json!("Minor Swing (Remix Remastered 2020)");
        let mut contradictory_manual_version = request.clone();
        contradictory_manual_version.version = Some("Live".into());
        contradictory_manual_version.provenance["manualFields"]["version"] = json!(true);
        let mut missing_guest_request = request.clone();
        missing_guest_request.provenance["artistCredits"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "name":"Requested Guest",
                "role":"guest artist",
                "joinPhrase":""
            }));
        for (track, row, opts, label) in [
            (
                &request,
                &wrong_artist,
                &release_only_options,
                "wrong artist",
            ),
            (
                &request,
                &wrong_source_id,
                &release_only_options,
                "wrong bound source ID",
            ),
            (
                &request,
                &wrong_origin,
                &release_only_options,
                "untrusted metadata origin",
            ),
            (
                &request,
                &composer_only,
                &release_only_options,
                "composer roles",
            ),
            (
                &request,
                &extra_ensemble,
                &release_only_options,
                "extra ensemble performer",
            ),
            (
                &missing_guest_request,
                &candidate,
                &release_only_options,
                "missing requested guest",
            ),
            (
                &wrong_isrc_request,
                &wrong_isrc,
                &release_only_options,
                "conflicting ISRC",
            ),
            (
                &request,
                &missing_duration,
                &release_only_options,
                "missing runtime",
            ),
            (
                &request,
                &over_runtime_cap,
                &bounded,
                "runtime over configured cap",
            ),
            (
                &request,
                &unknown_release,
                &release_only_options,
                "unknown version label",
            ),
            (
                &request,
                &compound_live,
                &release_only_options,
                "compound live release label",
            ),
            (
                &request,
                &compound_remix,
                &release_only_options,
                "compound remix release label",
            ),
            (
                &contradictory_manual_version,
                &candidate,
                &release_only_options,
                "contradictory manual version",
            ),
        ] {
            let result =
                assess_with_options(track, row, MatchLevel::Flexible, MatchStage::Resolved, opts);
            assert_ne!(result.action, MatchAction::Accept, "{label}: {result:?}");
        }

        let mut prohibited_mix = unspecified.clone();
        prohibited_mix.title = "Minor Swing (Remix)".into();
        prohibited_mix.source_metadata.as_mut().unwrap()["track"] = json!("Minor Swing (Remix)");
        let no_mixes = FlexibleMatchingOptions {
            allow_other_mixes: false,
            ..options
        };
        assert_eq!(
            assess_with_options(
                &request,
                &prohibited_mix,
                MatchLevel::Flexible,
                MatchStage::Resolved,
                &no_mixes
            )
            .action,
            MatchAction::Reject
        );

        let mut over_limit = unspecified;
        over_limit.duration_seconds = Some(241.0);
        over_limit.source_metadata.as_mut().unwrap()["duration"] = json!(241.0);
        let too_long = assess_with_options(
            &request,
            &over_limit,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &options,
        );
        assert!(too_long
            .reasons
            .contains(&MatchReason::DurationLimitExceeded));
        assert_eq!(too_long.action, MatchAction::Reject, "{too_long:?}");
    }

    #[test]
    fn flexible_duration_caps_do_not_change_exact_or_balanced_and_cannot_be_bypassed_by_recording_id(
    ) {
        let request = track();
        let mut candidate = cand();
        candidate.duration_seconds = Some(201.0);
        candidate.source_metadata.as_mut().unwrap()["duration"] = json!(201.0);
        let options = FlexibleMatchingOptions {
            allow_different_lengths: true,
            max_shorter_by_seconds: 0,
            max_longer_by_seconds: 0,
            ..Default::default()
        };
        for level in [MatchLevel::Exact, MatchLevel::Balanced] {
            assert_eq!(
                assess_with_options(&request, &candidate, level, MatchStage::Resolved, &options)
                    .action,
                MatchAction::Accept,
                "saved Flexible limits do not alter {level:?}"
            );
        }

        let recording_id = "ec12bebd-e1b9-42ff-892b-4aa4825ac8ea";
        let mut request = request;
        request.provenance["recordingId"] = json!(recording_id);
        let mut candidate = candidate;
        candidate.id = format!("musicbrainz:{recording_id}");
        candidate.provider = "musicbrainz".into();
        candidate.source_metadata.as_mut().unwrap()["provider"] = json!("musicbrainz");
        candidate.source_metadata.as_mut().unwrap()["verified"] = json!(true);
        candidate.source_metadata.as_mut().unwrap()["recordingId"] = json!(recording_id);
        candidate.duration_seconds = Some(250.0);
        candidate.source_metadata.as_mut().unwrap()["duration"] = json!(250.0);
        assert_eq!(
            assess_with_options(
                &request,
                &candidate,
                MatchLevel::Flexible,
                MatchStage::Resolved,
                &options,
            )
            .action,
            MatchAction::Reject,
            "same-recording IDs do not bypass an enabled, exceeded runtime cap"
        );
    }

    #[test]
    fn bacc_unknown_request_runtime_does_not_mean_over_cap_but_known_runtime_obeys_cap() {
        // Mirrors the saved Discogs row: exact title and two complete artist
        // credits, but no release duration, version, or ISRC. The candidate is
        // fresh yt-dlp evidence for the already identified YouTube recording.
        let request = |duration_seconds| Track {
            title: "Bacc Of The Bach".into(),
            artist: "Nipsey Hussle,Bino Rideaux".into(),
            duration_seconds,
            provenance: json!({
                "artistCredits":[
                    {"name":"Nipsey Hussle","creditedAs":"Nipsey Hussle","role":"Artist","artist":{"provider":"discogs","id":"1195171"}},
                    {"name":"Bino Rideaux","creditedAs":"Bino Rideaux","role":"Artist","artist":{"provider":"discogs","id":"4908344"}}
                ]
            }),
            ..Track::default()
        };
        let candidate = |duration_seconds| Candidate {
            provider: "youtube".into(),
            id: "youtube:rpCswezRrLs".into(),
            url: "https://www.youtube.com/watch?v=rpCswezRrLs".into(),
            title: "Bacc of the Bach".into(),
            duration_seconds,
            source_metadata: Some(json!({
                "provider":"youtube",
                "resolvedProviderId":"rpCswezRrLs",
                "sourceMetadataOrigin":"ytDlpFullInfo",
                "extractor":true,
                "track":"Bacc of the Bach",
                "catalogTitle":"Bacc of the Bach",
                "artists":["Nipsey Hussle","Bino Rideaux"],
                "artistCount":2,
                "duration":duration_seconds
            })),
            ..Candidate::default()
        };
        // A provider-bound catalog recording is needed to exercise accepted
        // duration alternatives; fresh YouTube evidence alone does not prove
        // a different-length performance.
        let catalog_candidate = |duration_seconds| Candidate {
            provider: "monochrome".into(),
            id: "monochrome:12345678901234567".into(),
            title: "Bacc of the Bach".into(),
            duration_seconds,
            source_metadata: Some(json!({
                "provider":"monochrome",
                "trackId":"12345678901234567",
                "catalogTitle":"Bacc of the Bach",
                "artistNames":["Nipsey Hussle","Bino Rideaux"],
                "performerCreditsComplete":true,
                "duration":duration_seconds
            })),
            ..Candidate::default()
        };
        let options = FlexibleMatchingOptions {
            allow_other_releases: true,
            allow_other_performances: true,
            allow_other_mixes: true,
            allow_other_artists: false,
            allow_different_lengths: true,
            max_shorter_by_seconds: 30,
            max_longer_by_seconds: 30,
            ..Default::default()
        };

        let mut no_length_cap = options;
        no_length_cap.allow_different_lengths = false;
        let unconstrained_unknown_runtime = assess_with_options(
            &request(None),
            &candidate(Some(198.0)),
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &no_length_cap,
        );
        assert_eq!(
            unconstrained_unknown_runtime.dimensions.title,
            Comparison::Agree
        );
        assert_eq!(
            unconstrained_unknown_runtime.dimensions.artists,
            Comparison::Agree
        );
        assert_eq!(
            unconstrained_unknown_runtime.dimensions.runtime,
            Comparison::Unknown
        );
        // A missing request runtime needs Strict's evidence (complete
        // credits or an identifier) or the explicit unknown-length option;
        // matching credit names alone are not enough.
        assert_ne!(
            unconstrained_unknown_runtime.action,
            MatchAction::Accept,
            "{unconstrained_unknown_runtime:?}"
        );
        assert_eq!(
            unconstrained_unknown_runtime.action,
            assess(
                &request(None),
                &candidate(Some(198.0)),
                MatchLevel::Balanced,
                MatchStage::Resolved
            )
            .action
        );
        let mut unknown_length_allowed = no_length_cap;
        unknown_length_allowed.allow_unknown_length = true;
        assert_eq!(
            assess_with_options(
                &request(None),
                &candidate(Some(198.0)),
                MatchLevel::Flexible,
                MatchStage::Resolved,
                &unknown_length_allowed,
            )
            .action,
            MatchAction::Accept
        );

        let missing_runtime = assess_with_options(
            &request(None),
            &candidate(Some(198.0)),
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &options,
        );
        assert_eq!(missing_runtime.dimensions.title, Comparison::Agree);
        assert_eq!(missing_runtime.dimensions.artists, Comparison::Agree);
        assert_eq!(missing_runtime.dimensions.runtime, Comparison::Unknown);
        assert_eq!(missing_runtime.dimensions.version, Comparison::Unknown);
        assert_eq!(
            missing_runtime.action, unconstrained_unknown_runtime.action,
            "{missing_runtime:?}"
        );
        assert_eq!(
            missing_runtime.relationship,
            unconstrained_unknown_runtime.relationship
        );
        assert!(missing_runtime
            .reasons
            .contains(&MatchReason::DurationLimitUnavailable));
        assert!(!missing_runtime
            .reasons
            .contains(&MatchReason::RuntimeConflict));
        assert!(!missing_runtime
            .reasons
            .contains(&MatchReason::VersionConflict));

        // Complete typed provider credits open the existing missing-runtime
        // catalog exception. That path is independent of the length cap and
        // remains valid when the candidate explicitly proves full credits.
        let mut complete_fresh_candidate = candidate(Some(198.0));
        complete_fresh_candidate.source_metadata.as_mut().unwrap()["performerCreditsComplete"] =
            json!(true);
        let complete_credits = assess_with_options(
            &request(None),
            &complete_fresh_candidate,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &options,
        );
        assert_eq!(complete_credits.dimensions.title, Comparison::Agree);
        assert_eq!(complete_credits.dimensions.artists, Comparison::Agree);
        assert_eq!(complete_credits.dimensions.runtime, Comparison::Unknown);
        assert_eq!(
            complete_credits.action,
            MatchAction::Accept,
            "{complete_credits:?}"
        );

        let known_runtime = request(Some(198.0));
        for delta in [30.0, -30.0] {
            let within = assess_with_options(
                &known_runtime,
                &catalog_candidate(Some(198.0 + delta)),
                MatchLevel::Flexible,
                MatchStage::Resolved,
                &options,
            );
            assert_eq!(within.dimensions.title, Comparison::Agree, "{within:?}");
            assert_eq!(within.dimensions.artists, Comparison::Agree, "{within:?}");
            assert_eq!(
                within.dimensions.runtime,
                Comparison::Conflict,
                "{within:?}"
            );
            assert_eq!(within.action, MatchAction::Accept, "{within:?}");
        }
        let over = assess_with_options(
            &known_runtime,
            &catalog_candidate(Some(229.0)),
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &options,
        );
        assert_eq!(over.dimensions.runtime, Comparison::Conflict, "{over:?}");
        assert_eq!(over.action, MatchAction::Reject, "{over:?}");
        assert!(over.reasons.contains(&MatchReason::DurationLimitExceeded));
    }

    #[test]
    fn enabling_length_limits_does_not_require_complete_credits_for_in_bound_close_alternatives() {
        let request = track();
        let mut candidate = cand();
        candidate.duration_seconds = Some(201.0);
        candidate.source_metadata.as_mut().unwrap()["duration"] = json!(201.0);
        candidate.source_metadata.as_mut().unwrap()["track"] = json!("Song (Live)");
        let options = FlexibleMatchingOptions {
            allow_other_performances: true,
            allow_different_lengths: true,
            max_shorter_by_seconds: 30,
            max_longer_by_seconds: 30,
            ..Default::default()
        };
        assert_eq!(
            assess_with_options(
                &request,
                &candidate,
                MatchLevel::Flexible,
                MatchStage::Resolved,
                &options,
            )
            .action,
            MatchAction::Accept
        );
    }
}

#[cfg(test)]
mod complete_caption_credit_tests {
    use super::*;
    use serde_json::json;
    fn requested() -> Track {
        Track {
            title: "Vibe With Me".into(),
            artist: "Nipsey Hussle,Bino Rideaux,Leon Thomas".into(),
            ..Track::default()
        }
    }
    fn caption(title: &str) -> Candidate {
        Candidate {
            id: "youtube:ExdT24gJngk".into(),
            provider: "youtube".into(),
            title: title.into(),
            uploader: Some("Nipsey Hussle".into()),
            duration_seconds: Some(232.),
            source_metadata: Some(json!({"catalogTitle":title,"track":title,"duration":232,
                "extractor":true,"resolvedProviderId":"ExdT24gJngk","sourceMetadataOrigin":"ytDlpCandidateMetadata"})),
            ..Candidate::default()
        }
    }
    #[test]
    fn ordinary_with_in_a_title_does_not_invent_a_featured_performer() {
        for title in ["Vibe With Me", "Come With Me", "Dancing With Myself"] {
            assert!(guest_from_title(title).is_empty(), "{title}");
        }
        assert_eq!(
            guest_from_title("Song - with Guest Artist"),
            vec!["Guest Artist"]
        );
        assert_eq!(
            guest_from_title("Song (feat. Guest Artist) (Official Audio)"),
            vec!["Guest Artist"]
        );
    }
    #[test]
    fn captured_vibe_official_caption_has_complete_credits_at_search_and_resolution() {
        let candidate = caption(
            "Nipsey Hussle x Bino Rideaux - Vibe With Me (feat. Leon Thomas) (Official Audio)",
        );
        for stage in [MatchStage::Search, MatchStage::Resolved] {
            let result = assess(&requested(), &candidate, MatchLevel::Balanced, stage);
            assert_eq!(result.dimensions.title, Comparison::Agree);
            assert_eq!(result.dimensions.artists, Comparison::Agree);
            assert!(result.evidence.as_ref().unwrap().complete_performer_credits);
            assert_eq!(
                result.action,
                match stage {
                    MatchStage::Search => MatchAction::Inspect,
                    MatchStage::Resolved => MatchAction::Accept,
                }
            );
            assert_eq!(result.relationship, MatchRelationship::Probable);
            assert_ne!(
                assess(&requested(), &candidate, MatchLevel::Exact, stage).action,
                MatchAction::Accept
            );
        }
    }
    #[test]
    fn explicit_feature_and_collaboration_punctuation_is_equivalent_without_alias_guessing() {
        for join in [" & ", " and ", " x ", " X ", " × ", ", "] {
            let text = format!(
                "Nipsey Hussle{join}Bino Rideaux – Vibe With Me [featuring Leon Thomas] [Official Audio]"
            );
            assert_eq!(
                assess(
                    &requested(),
                    &caption(&text),
                    MatchLevel::Balanced,
                    MatchStage::Resolved
                )
                .action,
                MatchAction::Accept,
                "{join}"
            );
        }
        let candidate = caption(
            "Nipsey Hussle & Bino Rideaux - Vibe With Me (feat. Leon Thomas) (Official Audio)",
        );
        let mut canonical = requested();
        canonical.artist = "Nipsey Hussle,Bino Rideaux,Leon Thomas III".into();
        assert_ne!(
            assess(
                &canonical,
                &candidate,
                MatchLevel::Balanced,
                MatchStage::Resolved
            )
            .action,
            MatchAction::Accept
        );
        // A separately verified alias variant may use the exact source spelling;
        // the evaluator itself never infers an artist identity from a suffix.
        let mut verified_variant = canonical;
        verified_variant.artist = requested().artist;
        assert_eq!(
            assess(
                &verified_variant,
                &candidate,
                MatchLevel::Balanced,
                MatchStage::Resolved
            )
            .action,
            MatchAction::Accept
        );
    }
    #[test]
    fn incomplete_wrong_extra_or_substring_credits_cannot_complete_a_caption() {
        for text in [
            "Nipsey Hussle & Bino Rideaux - Vibe With Me (Official Audio)",
            "Nipsey Hussle & Bino Rideaux - Vibe With Me (feat. Another Guest) (Official Audio)",
            "Nipsey Hussle & Bino Rideaux - Vibe With Me (feat. Leon Thomas & Another Guest) (Official Audio)",
            "Nipsey Hussle & Bino Rideaux & Another Artist - Vibe With Me (feat. Leon Thomas) (Official Audio)",
            "Nipsey Hussle Tribute & Bino Rideaux - Vibe With Me (feat. Leon Thomas) (Official Audio)",
        ] {
            let result = assess(
                &requested(),
                &caption(text),
                MatchLevel::Balanced,
                MatchStage::Resolved,
            );
            assert_ne!(result.action, MatchAction::Accept, "{text}");
            assert!(!result
                .evidence
                .as_ref()
                .unwrap()
                .complete_performer_credits, "{text}");
        }
    }
    #[test]
    fn presentation_stripping_does_not_hide_semantic_version_conflicts() {
        for version in ["Live", "Instrumental", "Remix", "432Hz"] {
            for text in [
                format!(
                    "Nipsey Hussle x Bino Rideaux - Vibe With Me (feat. Leon Thomas) ({version}) (Official Audio)"
                ),
                format!(
                    "Nipsey Hussle x Bino Rideaux - Vibe With Me ({version}) (feat. Leon Thomas) (Official Audio)"
                ),
            ] {
                assert_ne!(
                    assess(
                        &requested(),
                        &caption(&text),
                        MatchLevel::Balanced,
                        MatchStage::Resolved
                    )
                    .action,
                    MatchAction::Accept,
                    "{text}"
                );
            }
        }
    }
}

#[cfg(test)]
mod canonical_catalog_contradiction_tests {
    use super::*;
    use serde_json::json;
    fn requested() -> Track {
        Track {
            title: "Title".into(),
            artist: "Artist".into(),
            duration_seconds: Some(200.),
            ..Track::default()
        }
    }
    fn candidate(canonical: &str) -> Candidate {
        Candidate {
            id: "monochrome:42".into(),
            provider: "monochrome".into(),
            title: "Artist - Title".into(),
            duration_seconds: Some(200.),
            source_metadata: Some(
                json!({"provider":"monochrome","trackId":"42","catalogTitle":canonical,"artistNames":["Artist"],"artistCount":1}),
            ),
            ..Candidate::default()
        }
    }
    #[test]
    fn stale_display_and_track_fields_cannot_override_bound_catalog_title() {
        for canonical in ["Other Title", "Unrelated Literal - Title"] {
            for track_field in [None, Some("Artist - Title")] {
                let mut c = candidate(canonical);
                if let Some(value) = track_field {
                    c.source_metadata.as_mut().unwrap()["track"] = json!(value);
                }
                for level in [
                    MatchLevel::Exact,
                    MatchLevel::Balanced,
                    MatchLevel::Flexible,
                ] {
                    let result = assess(&requested(), &c, level, MatchStage::Resolved);
                    assert_eq!(result.dimensions.title, Comparison::Conflict, "{canonical}");
                    assert_eq!(result.action, MatchAction::Reject);
                }
            }
        }
        let mut incomplete = candidate("Other Title");
        incomplete
            .source_metadata
            .as_mut()
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("artistNames");
        assert_eq!(
            assess(
                &requested(),
                &incomplete,
                MatchLevel::Balanced,
                MatchStage::Resolved
            )
            .action,
            MatchAction::Reject
        );
    }
    #[test]
    fn matching_display_cannot_repair_different_bound_performer_or_source_id() {
        let mut artist = candidate("Title");
        artist.source_metadata.as_mut().unwrap()["artistNames"] = json!(["Different Performer"]);
        let mut wrong_id = candidate("Title");
        wrong_id.source_metadata.as_mut().unwrap()["trackId"] = json!("99");
        for level in [
            MatchLevel::Exact,
            MatchLevel::Balanced,
            MatchLevel::Flexible,
        ] {
            let wrong_artist = assess(&requested(), &artist, level, MatchStage::Resolved);
            assert_eq!(wrong_artist.action, MatchAction::Reject, "{wrong_artist:?}");
            let result = assess(&requested(), &wrong_id, level, MatchStage::Resolved);
            assert_eq!(result.action, MatchAction::Reject);
            assert!(result
                .reasons
                .contains(&MatchReason::SourceIdentityConflict));
        }
    }
    #[test]
    fn fresh_canonical_title_wins_and_full_caption_needs_provider_credit_corroboration() {
        let mut c = candidate("Title");
        c.title = "Unrelated stale display".into();
        c.source_metadata.as_mut().unwrap()["track"] = json!("Different stale track field");
        assert_eq!(
            assess(&requested(), &c, MatchLevel::Balanced, MatchStage::Resolved).action,
            MatchAction::Accept
        );
        c.source_metadata.as_mut().unwrap()["catalogTitle"] = json!("Artist - Title");
        assert_eq!(
            assess(&requested(), &c, MatchLevel::Balanced, MatchStage::Resolved).action,
            MatchAction::Accept
        );
        c.source_metadata.as_mut().unwrap()["catalogTitle"] = json!("Different Performer - Title");
        assert_eq!(
            assess(&requested(), &c, MatchLevel::Balanced, MatchStage::Resolved).action,
            MatchAction::Reject
        );
    }
    #[test]
    fn canonical_nested_version_cannot_be_hidden_by_stale_track_display() {
        let mut c = candidate("Artist - Title (Live) (Official Audio)");
        c.source_metadata.as_mut().unwrap()["track"] = json!("Artist - Title");
        assert_eq!(
            assess(&requested(), &c, MatchLevel::Balanced, MatchStage::Resolved).action,
            MatchAction::Reject
        );
    }
    #[test]
    fn bound_canonical_featured_caption_keeps_complete_vibe_credit_path() {
        let track = Track {
            title: "Vibe With Me".into(),
            artist: "Nipsey Hussle,Bino Rideaux,Leon Thomas".into(),
            ..Track::default()
        };
        let full =
            "Nipsey Hussle x Bino Rideaux - Vibe With Me (feat. Leon Thomas) (Official Audio)";
        let c = Candidate {
            provider: "spotify".into(),
            title: "Unrelated stale display".into(),
            duration_seconds: Some(231.),
            source_metadata: Some(
                json!({"provider":"spotify","catalog":true,"catalogTitle":full,"track":"Unrelated stale display","artistNames":["Nipsey Hussle","Bino Rideaux","Leon Thomas"],"artistCount":3}),
            ),
            ..Candidate::default()
        };
        let result = assess(&track, &c, MatchLevel::Balanced, MatchStage::Resolved);
        assert_eq!(result.dimensions.title, Comparison::Agree);
        assert_eq!(result.dimensions.artists, Comparison::Agree);
        assert!(result.evidence.as_ref().unwrap().complete_performer_credits);
        assert_eq!(result.action, MatchAction::Accept);
    }
}

#[cfg(test)]
mod stage_one_regressions {
    use super::*;
    use serde_json::json;
    fn request() -> Track {
        Track {
            title: "Song".into(),
            artist: "Artist".into(),
            duration_seconds: Some(200.0),
            ..Default::default()
        }
    }
    fn candidate() -> Candidate {
        Candidate {
            provider: "youtube".into(),
            title: "Artist - Song".into(),
            duration_seconds: Some(200.0),
            source_metadata: Some(
                json!({"provider":"youtube","track":"Song","artists":["Artist"],"artistCount":1}),
            ),
            ..Default::default()
        }
    }
    fn cells(mut test: impl FnMut(MatchLevel, MatchStage)) {
        for level in [
            MatchLevel::Exact,
            MatchLevel::Balanced,
            MatchLevel::Flexible,
        ] {
            for stage in [MatchStage::Search, MatchStage::Resolved] {
                test(level, stage);
            }
        }
    }
    #[test]
    fn unknown_annotations_remain_uncertain_in_all_modes_and_stages() {
        for suffix in ["[432Hz]", "(Unclassified Edition)"] {
            let mut c = candidate();
            c.title = format!("Artist - Song {suffix}");
            c.source_metadata.as_mut().unwrap()["track"] = json!(c.title);
            cells(|level, stage| {
                let a = assess(&request(), &c, level, stage);
                assert_eq!(
                    a.relationship,
                    MatchRelationship::Unresolved,
                    "{suffix} {level:?} {stage:?}: {a:?}"
                );
                assert_eq!(
                    a.action,
                    if stage == MatchStage::Search {
                        MatchAction::Inspect
                    } else {
                        MatchAction::Enrich
                    }
                );
                assert!(a.reasons.contains(&MatchReason::UnresolvedAnnotation));
            });
        }
    }
    #[test]
    fn explicit_tempo_mix_is_refused_without_mix_permission() {
        let mut c = candidate();
        c.title = "Artist - Song [Slowed + Reverb]".into();
        c.source_metadata.as_mut().unwrap()["track"] = json!(c.title);
        cells(|level, stage| {
            let assessment = assess(&request(), &c, level, stage);
            assert_eq!(
                assessment.action,
                MatchAction::Reject,
                "{level:?} {stage:?}: {assessment:?}"
            );
            assert!(assessment.reasons.contains(&MatchReason::VersionConflict));
        });
    }
    #[test]
    fn caption_semantics_survive_clean_structured_fields_and_nested_presentation() {
        for caption in [
            "Artist - Song (Live)",
            "Artist - Song (Live) (Official Audio)",
            "Artist - Song (Official Audio) (Live)",
        ] {
            let mut c = candidate();
            c.title = caption.into();
            cells(|level, stage| {
                let a = assess(&request(), &c, level, stage);
                if level == MatchLevel::Flexible {
                    assert_eq!(a.action, MatchAction::Reject, "{caption} {a:?}");
                    let options = FlexibleMatchingOptions {
                        allow_other_performances: true,
                        ..Default::default()
                    };
                    let a = assess_with_options(&request(), &c, level, stage, &options);
                    assert_eq!(
                        a.relationship,
                        MatchRelationship::Alternative,
                        "{caption} {a:?}"
                    );
                    assert_eq!(
                        a.action,
                        if stage == MatchStage::Search {
                            MatchAction::Inspect
                        } else {
                            MatchAction::Accept
                        }
                    );
                } else {
                    assert_eq!(a.relationship, MatchRelationship::Unresolved);
                    assert_eq!(a.action, MatchAction::Reject);
                }
            });
        }
    }
    #[test]
    fn contradictory_explicit_versions_require_enrichment() {
        let mut t = request();
        t.title = "Song (Live)".into();
        t.version = Some("Original Mix".into());
        cells(|level, stage| {
            let a = assess(&t, &candidate(), level, stage);
            assert_eq!(a.relationship, MatchRelationship::Unresolved);
            assert_eq!(
                a.action,
                if stage == MatchStage::Search {
                    MatchAction::Inspect
                } else {
                    MatchAction::Enrich
                }
            );
            assert!(a.reasons.contains(&MatchReason::ConflictingRequestVersions));
        });
        let mut c = candidate();
        c.title = "Artist - Song (Live)".into();
        c.source_metadata.as_mut().unwrap()["version"] = json!("Original Mix");
        cells(|level, stage| {
            let a = assess(&request(), &c, level, stage);
            assert_eq!(a.relationship, MatchRelationship::Unresolved);
            assert_eq!(
                a.action,
                if stage == MatchStage::Search {
                    MatchAction::Inspect
                } else {
                    MatchAction::Enrich
                }
            );
            assert!(a
                .reasons
                .contains(&MatchReason::ConflictingCandidateVersions));
        });
    }
    #[test]
    fn unicode_marker_positions_never_slice_expanded_lowercase_bytes() {
        for text in [
            "İ feat. Å",
            "İ ft. Å",
            "İ - with Å",
            "İ w/Å",
            "\u{1f600} feat. Å",
            "İ (",
            "İ [feat. Å]",
            "ÅßΣ\u{301} ft. İ",
        ] {
            let mut t = request();
            t.title = text.into();
            let mut c = candidate();
            c.title = text.into();
            c.source_metadata.as_mut().unwrap()["track"] = json!(text);
            cells(|level, stage| {
                let _ = assess(&t, &c, level, stage);
            });
        }
    }
    #[test]
    fn missing_title_and_artist_are_uncertain_not_agreement() {
        for artist_case in [false, true] {
            let mut t = request();
            let mut c = candidate();
            if artist_case {
                t.artist.clear();
                c.source_metadata.as_mut().unwrap()["artists"] = json!(["???"]);
            } else {
                t.title.clear();
                c.title = "???".into();
                c.source_metadata.as_mut().unwrap()["track"] = json!("???");
            }
            cells(|level, stage| {
                let a = assess(&t, &c, level, stage);
                assert_eq!(a.relationship, MatchRelationship::Unresolved);
                assert_ne!(a.action, MatchAction::Accept);
                assert!(a.reasons.contains(&MatchReason::EmptyIdentityKey));
                assert_eq!(
                    if artist_case {
                        a.dimensions.artists
                    } else {
                        a.dimensions.title
                    },
                    Comparison::Unknown
                );
            });
        }
    }
    #[test]
    fn complete_extra_performer_is_a_conflict_in_every_mode_and_stage() {
        let mut c = candidate();
        c.source_metadata.as_mut().unwrap()["artists"] = json!(["Artist", "Other Singer"]);
        c.source_metadata.as_mut().unwrap()["artistCount"] = json!(2);
        let mut t = request();
        t.provenance = json!({"performerCreditsComplete":true,"manualFields":{"performerCreditsComplete":true}});
        cells(|level, stage| {
            let a = assess(&t, &c, level, stage);
            assert_eq!(a.dimensions.artists, Comparison::Conflict);
            assert_eq!(a.relationship, MatchRelationship::Unresolved);
            assert_eq!(a.action, MatchAction::Reject);
            assert!(a.reasons.contains(&MatchReason::ArtistConflict));
        });
    }

    #[test]
    fn indexed_candidate_extras_are_uncertain_without_closed_world_request_credits() {
        let mut c = candidate();
        c.source_metadata.as_mut().unwrap()["artists"] = json!(["Artist", "Other Singer"]);
        c.source_metadata.as_mut().unwrap()["artistCount"] = json!(2);
        let t = request();
        for stage in [MatchStage::Search, MatchStage::Resolved] {
            let exact = assess(&t, &c, MatchLevel::Exact, stage);
            assert_eq!(exact.dimensions.artists, Comparison::Agree);
            assert!(exact
                .evidence
                .as_ref()
                .unwrap()
                .extra_performers
                .contains(&"other singer".to_owned()));
            assert_eq!(exact.action, MatchAction::Inspect, "{stage:?}: {exact:?}");
            assert_eq!(
                exact.relationship,
                MatchRelationship::Probable,
                "{stage:?}: {exact:?}"
            );
            assert_eq!(exact.proof_strength, ProofStrength::MetadataOnly);

            let balanced = assess(&t, &c, MatchLevel::Balanced, stage);
            assert_eq!(balanced.dimensions.artists, Comparison::Agree);
            assert_eq!(balanced.relationship, MatchRelationship::Probable);

            let flexible = assess(&t, &c, MatchLevel::Flexible, stage);
            assert_eq!(flexible.relationship, MatchRelationship::Probable);
            assert_eq!(
                flexible.action,
                if stage == MatchStage::Search {
                    MatchAction::Inspect
                } else {
                    MatchAction::Accept
                }
            );
        }
    }

    #[test]
    fn manual_completeness_authority_needs_an_explicit_true_assertion() {
        let mut c = candidate();
        c.source_metadata.as_mut().unwrap()["artists"] = json!(["Artist", "Other Singer"]);
        c.source_metadata.as_mut().unwrap()["artistCount"] = json!(2);
        for provenance in [
            json!({"manualFields":{"performerCreditsComplete":true}}),
            json!({"performerCreditsComplete":false,"manualFields":{"performerCreditsComplete":true}}),
        ] {
            let t = Track {
                provenance,
                ..request()
            };
            cells(|level, stage| {
                let a = assess(&t, &c, level, stage);
                assert!(
                    !a.evidence
                        .as_ref()
                        .unwrap()
                        .requested_performer_credits_complete
                );
                assert_ne!(a.action, MatchAction::Reject);
            });
        }
    }
    #[test]
    fn canonical_nested_isrc_is_compared_and_manual_precedence_preserved() {
        let mut t = request();
        t.provenance = json!({"remoteCatalog":{"isrc":"USAAA2400001"}});
        let mut c = candidate();
        c.source_metadata.as_mut().unwrap()["isrc"] = json!("USBBB2400002");
        cells(|level, stage| {
            let a = assess(&t, &c, level, stage);
            assert_eq!(a.dimensions.isrc, Comparison::Conflict);
            assert_eq!(a.action, MatchAction::Reject);
            assert!(a.reasons.contains(&MatchReason::IsrcConflict));
        });
        t.isrc = Some("USBBB2400002".into());
        t.provenance["manualFields"] = json!({"isrc":true});
        cells(|level, stage| {
            let a = assess(&t, &c, level, stage);
            assert_eq!(a.dimensions.isrc, Comparison::Agree);
            assert!(!a
                .reasons
                .contains(&MatchReason::ConflictingRequestIdentifiers));
        });
    }
    #[test]
    fn balanced_catalog_eligibility_is_inherited_by_flexible() {
        let mut t = request();
        t.duration_seconds = None;
        let mut c = candidate();
        c.provider = "monochrome".into();
        c.id = "monochrome:1".into();
        c.duration_seconds = None;
        c.source_metadata = Some(
            json!({"provider":"monochrome","trackId":"1","catalogTitle":"Song","artists":["Artist"],"artistCount":1,"performerCreditsComplete":true}),
        );
        for stage in [MatchStage::Search, MatchStage::Resolved] {
            let balanced = assess(&t, &c, MatchLevel::Balanced, stage);
            let flexible = assess(&t, &c, MatchLevel::Flexible, stage);
            assert_eq!(balanced.relationship, MatchRelationship::Probable);
            assert_eq!(flexible.relationship, balanced.relationship);
            assert_eq!(flexible.action, balanced.action);
            assert_eq!(
                flexible.action,
                if stage == MatchStage::Search {
                    MatchAction::Inspect
                } else {
                    MatchAction::Accept
                }
            );
        }
    }
}

#[cfg(test)]
mod video_edition_fallback_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn video_edition_with_lyric_presentation_obeys_length_policy_and_rejects_covers() {
        let request = Track {
            title: "Nunca (Versión Video)".into(),
            artist: "Karamelo Santo".into(),
            duration_seconds: Some(204.546),
            ..Track::default()
        };
        let title = "Karamelo Santo - Nunca (versión videoclip - lyrics)";
        let candidate = Candidate {
            provider: "youtube".into(),
            id: "youtube:Q_JrK6dfIi8".into(),
            url: "https://www.youtube.com/watch?v=Q_JrK6dfIi8".into(),
            title: title.into(),
            duration_seconds: Some(184.),
            source_metadata: Some(
                json!({"provider":"youtube","resolvedProviderId":"Q_JrK6dfIi8",
                "sourceMetadataOrigin":"ytDlpFullInfo","track":title}),
            ),
            ..Candidate::default()
        };
        let policy = FlexibleMatchingOptions {
            allow_other_releases: true,
            allow_other_performances: true,
            allow_other_mixes: true,
            allow_other_artists: false,
            allow_different_lengths: true,
            max_shorter_by_seconds: 30,
            max_longer_by_seconds: 30,
            ..Default::default()
        };
        let result = assess_with_options(
            &request,
            &candidate,
            MatchLevel::Flexible,
            MatchStage::Resolved,
            &policy,
        );
        assert_eq!(result.action, MatchAction::Accept, "{result:?}");
        assert_eq!(result.dimensions.version, Comparison::Agree);
        for level in [MatchLevel::Exact, MatchLevel::Balanced] {
            assert_ne!(
                assess_with_options(&request, &candidate, level, MatchStage::Resolved, &policy)
                    .action,
                MatchAction::Accept
            );
        }
        // A named performance requires the separate different-lengths option
        // even when its runtime fits the ordinary Flexible tolerance.
        let shorter_limit = FlexibleMatchingOptions {
            max_shorter_by_seconds: 10,
            ..policy.clone()
        };
        let lengths_off = FlexibleMatchingOptions {
            allow_different_lengths: false,
            ..policy.clone()
        };
        for options in [&shorter_limit, &lengths_off] {
            assert_eq!(
                assess_with_options(
                    &request,
                    &candidate,
                    MatchLevel::Flexible,
                    MatchStage::Resolved,
                    options
                )
                .action,
                MatchAction::Reject
            );
        }
        let mut inside_bound = candidate.clone();
        inside_bound.duration_seconds = Some(175.);
        assert_eq!(
            assess_with_options(
                &request,
                &inside_bound,
                MatchLevel::Flexible,
                MatchStage::Resolved,
                &policy
            )
            .action,
            MatchAction::Accept
        );
        // Larger differences also reject when the option or its bound disallows them.
        let mut much_shorter = candidate.clone();
        much_shorter.duration_seconds = Some(170.);
        for (options, expected) in [
            (&shorter_limit, MatchAction::Reject),
            (&lengths_off, MatchAction::Reject),
            (&policy, MatchAction::Reject),
        ] {
            assert_eq!(
                assess_with_options(
                    &request,
                    &much_shorter,
                    MatchLevel::Flexible,
                    MatchStage::Resolved,
                    options
                )
                .action,
                expected,
                "{options:?}"
            );
        }
        let mut cover = candidate.clone();
        cover.title = "Cachimba la Modorra - Nunca (Cover de Karamelo Santo)".into();
        cover.source_metadata.as_mut().unwrap()["track"] = json!(cover.title);
        cover.duration_seconds = Some(196.);
        for stage in [MatchStage::Search, MatchStage::Resolved] {
            let result =
                assess_with_options(&request, &cover, MatchLevel::Flexible, stage, &policy);
            assert_eq!(result.action, MatchAction::Reject, "{stage:?}: {result:?}");
        }
    }
}

#[cfg(test)]
mod catalog_annotation_gloss_tests {
    use super::*;
    use serde_json::json;

    const RECORDING_ID: &str = "37f0cdd3-2ee4-43b5-a16a-f22a3863e30f";
    const MAIN_ARTIST_ID: &str = "3c8949b0-a58f-4dd3-af85-f8eac2d2a2c4";
    const SECOND_ARTIST_ID: &str = "e5be8445-a7f9-4656-b4b1-0a3a20ad1c33";

    fn request() -> Track {
        Track {
            id: format!("musicbrainz:{RECORDING_ID}"),
            provider: "musicbrainz".into(),
            provider_id: RECORDING_ID.into(),
            source_url: format!("https://musicbrainz.org/recording/{RECORDING_ID}"),
            title: "Dunya".into(),
            artist: "Mark Di Meo, Rose Caviar".into(),
            version: Some("Extended Mix".into()),
            genre: Some("Afro House".into()),
            release_date: Some("2026-10-07".into()),
            duration_seconds: Some(288.0),
            provenance: json!({
                "catalog": {
                    "provider":"musicbrainz",
                    "recordingId":RECORDING_ID,
                    "verified":true,
                    "performerCreditsComplete":true,
                    "artistCount":2,
                    "artists":[
                        {"provider":"musicbrainz","id":MAIN_ARTIST_ID,"name":"Mark Di Meo","role":"artist"},
                        {"provider":"musicbrainz","id":SECOND_ARTIST_ID,"name":"Rose Caviar","role":"artist"}
                    ]
                }
            }),
            ..Track::default()
        }
    }

    fn candidate() -> Candidate {
        let title = "Mark Di Meo, Rose Caviar - Dunya (Extended Mix) [AFRO HOUSE] (Oct. 2026)";
        Candidate {
            id: "youtube:5JW2u7FYaCQ".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=5JW2u7FYaCQ".into(),
            title: title.into(),
            duration_seconds: Some(288.0),
            source_metadata: Some(json!({
                "provider":"youtube",
                "track":title,
                "version":"Extended Mix",
                "resolvedProviderId":"5JW2u7FYaCQ",
                "sourceMetadataOrigin":"ytDlpCandidateMetadata",
                "performerCreditsComplete":true,
                "artists":["Mark Di Meo","Rose Caviar"],
                "artistCount":2
            })),
            ..Candidate::default()
        }
    }

    #[test]
    fn catalog_genre_and_release_month_corroborate_only_the_exact_uploader_suffixes() {
        let request = request();
        let candidate = candidate();
        assert!(verified_request_catalog(&request));
        assert!(annotation_release_month("Oct. 2026").is_some());
        assert_eq!(release_month("2026-10-01-garbage"), None);
        assert_eq!(release_month("2026-1"), None);
        assert_eq!(release_month("2026-10-1"), None);
        assert_eq!(release_month("2026-+1-01"), None);
        assert_eq!(release_month("2026-10-+1"), None);
        assert_eq!(release_month("2026-02-29"), None);
        assert_eq!(release_month("2024-02-29"), Some((2024, 2)));
        let prepared = prepare(&request, &candidate);
        assert!(prepared.facts.unresolved_candidate_title_gloss);
        assert!(prepared.facts.catalog_annotation_title_gloss);

        let exact = assess(
            &request,
            &candidate,
            MatchLevel::Exact,
            MatchStage::Resolved,
        );
        assert_ne!(exact.action, MatchAction::Accept, "{exact:?}");
        assert!(exact.reasons.contains(&MatchReason::UnresolvedAnnotation));
        for level in [MatchLevel::Balanced, MatchLevel::Flexible] {
            let result = assess(&request, &candidate, level, MatchStage::Resolved);
            assert_eq!(result.action, MatchAction::Accept, "{level:?}: {result:?}");
            assert_eq!(result.dimensions.version, Comparison::Agree, "{result:?}");
            assert_eq!(result.dimensions.runtime, Comparison::Agree, "{result:?}");
            assert!(result.evidence.as_ref().unwrap().complete_performer_credits);
            let annotations = &result.evidence.as_ref().unwrap().unresolved_annotations;
            assert_eq!(annotations.len(), 4, "preserve both title observations");
            assert_eq!(
                annotations
                    .iter()
                    .map(|observation| observation.annotation.value.as_str())
                    .collect::<std::collections::HashSet<_>>()
                    .len(),
                2
            );
        }
    }

    #[test]
    fn catalog_annotation_gloss_fails_closed_without_all_corroboration_and_identity_gates() {
        for (name, mutate) in [
            ("missing genre", 0),
            ("wrong genre", 1),
            ("missing date", 2),
            ("wrong date", 3),
            ("malformed date", 4),
            ("runtime conflict", 5),
            ("version conflict", 6),
            ("live evidence", 7),
            ("manual genre", 8),
            ("unbound request", 9),
            ("manual release date", 10),
            ("source id conflict", 11),
            ("ISRC conflict", 12),
        ] {
            let mut request = request();
            let mut candidate = candidate();
            match mutate {
                0 => request.genre = None,
                1 => request.genre = Some("Deep House".into()),
                2 => request.release_date = None,
                3 => request.release_date = Some("2026-09-01".into()),
                4 => request.release_date = Some("2026-10-01-garbage".into()),
                5 => candidate.duration_seconds = Some(270.0),
                6 => candidate.source_metadata.as_mut().unwrap()["version"] = json!("Radio Edit"),
                7 => {
                    candidate.title.push_str(" (Live)");
                    candidate.source_metadata.as_mut().unwrap()["track"] = json!(candidate.title);
                }
                8 => request.provenance["manualFields"]["genre"] = json!(true),
                9 => {
                    request.source_url =
                        "https://musicbrainz.org/recording/00000000-0000-0000-0000-000000000000"
                            .into()
                }
                10 => request.provenance["manualFields"]["releaseDate"] = json!(true),
                11 => {
                    candidate.source_metadata.as_mut().unwrap()["resolvedProviderId"] =
                        json!("wrong-upload-id")
                }
                12 => {
                    request.isrc = Some("USABC2600001".into());
                    candidate.source_metadata.as_mut().unwrap()["isrc"] = json!("USDEF2600001");
                }
                _ => unreachable!(),
            }
            for level in [
                MatchLevel::Exact,
                MatchLevel::Balanced,
                MatchLevel::Flexible,
            ] {
                let result = assess(&request, &candidate, level, MatchStage::Resolved);
                assert_ne!(
                    result.action,
                    MatchAction::Accept,
                    "{name} {level:?}: {result:?}"
                );
            }
        }
    }

    #[test]
    fn exact_catalog_refresh_corroborates_real_caption_without_claiming_complete_request_credits() {
        let mut request = request();
        request.id = "beatport:30573209".into();
        request.provider = "beatport".into();
        request.provider_id = "30573209".into();
        request.source_url = "https://www.beatport.com/track/dunya/30573209".into();
        request.duration_seconds = Some(287.213);
        let observation = Track {
            provider: request.provider.clone(),
            provider_id: request.provider_id.clone(),
            source_url: request.source_url.clone(),
            genre: request.genre.clone(),
            release_date: Some("2026-10-02".into()),
            provenance: json!({"catalog":"beatport","catalogProvider":"beatport","raw":{"id":30573209}}),
            ..Track::default()
        };
        request.provenance = json!({"browserImport":true,"playbackCatalogAnnotations":observation});
        let mut candidate = candidate();
        let meta = candidate
            .source_metadata
            .as_mut()
            .unwrap()
            .as_object_mut()
            .unwrap();
        meta.remove("performerCreditsComplete");
        meta.remove("artists");
        meta.remove("artistCount");
        assert!(!prepare(&request, &candidate).facts.request_credits_complete);
        for level in [MatchLevel::Balanced, MatchLevel::Flexible] {
            let result = assess(&request, &candidate, level, MatchStage::Resolved);
            assert_eq!(result.action, MatchAction::Accept, "{level:?}: {result:?}");
        }
        // A native catalog row already contains the same evidence and should
        // not need an otherwise redundant provider refresh.
        let mut native = request.clone();
        native.provenance = observation.provenance.clone();
        for level in [MatchLevel::Balanced, MatchLevel::Flexible] {
            assert_eq!(
                assess(&native, &candidate, level, MatchStage::Resolved).action,
                MatchAction::Accept
            );
        }
        assert_ne!(
            assess(
                &request,
                &candidate,
                MatchLevel::Exact,
                MatchStage::Resolved
            )
            .action,
            MatchAction::Accept
        );
        for mutation in 0..8 {
            let mut changed = request.clone();
            let mut source = candidate.clone();
            match mutation {
                0 => {
                    changed.provenance["playbackCatalogAnnotations"]["providerId"] =
                        json!("different")
                }
                1 => {
                    changed.provenance["playbackCatalogAnnotations"]["sourceUrl"] =
                        json!("https://www.beatport.com/track/dunya/123")
                }
                2 => {
                    changed.provenance["playbackCatalogAnnotations"]["genre"] = json!("Deep House")
                }
                3 => {
                    changed.provenance["playbackCatalogAnnotations"]["releaseDate"] =
                        json!("2026-11-02")
                }
                4 => {
                    changed.provenance["playbackCatalogAnnotations"]["provenance"]["raw"]["id"] =
                        json!(123)
                }
                5 => changed.provenance["manualFields"] = json!({"genre":true}),
                6 => source.duration_seconds = Some(178.),
                7 => {
                    source.title = source.title.replace("Rose Caviar", "Other Artist");
                    source.source_metadata.as_mut().unwrap()["track"] = json!(source.title);
                }
                _ => unreachable!(),
            }
            for level in [MatchLevel::Balanced, MatchLevel::Flexible] {
                assert_ne!(
                    assess(&changed, &source, level, MatchStage::Resolved).action,
                    MatchAction::Accept,
                    "mutation {mutation} {level:?}"
                );
            }
        }
    }

    #[test]
    fn browser_imported_beatport_tags_do_not_supply_closed_world_request_credit_proof() {
        let mut request = request();
        request.id = "beatport:30573209".into();
        request.provider = "beatport".into();
        request.provider_id = "30573209".into();
        request.source_url = "https://www.beatport.com/track/dunya/30573209".into();
        request.provenance = json!({
            "browserImport":true,
            "captureProvider":"beatport",
            "sourceKind":"chart",
            "identity":"unverified browser capture",
            "rawCaptures":[{
                "providerId":"30573209",
                "sourceUrl":"https://www.beatport.com/track/dunya/30573209",
                "title":"Dunya",
                "artist":"Mark Di Meo, Rose Caviar",
                "version":"Extended Mix",
                "genre":"Afro House",
                "releaseDate":"2026-10-07"
            }],
            "artistCredits":[
                {"name":"Mark Di Meo","provenance":"beatportStructuredCredits"},
                {"name":"Rose Caviar","provenance":"beatportStructuredCredits"}
            ]
        });
        let candidate = candidate();
        for level in [
            MatchLevel::Exact,
            MatchLevel::Balanced,
            MatchLevel::Flexible,
        ] {
            let result = assess(&request, &candidate, level, MatchStage::Resolved);
            assert_ne!(result.action, MatchAction::Accept, "{level:?}: {result:?}");
            assert!(result.reasons.contains(&MatchReason::UnresolvedAnnotation));
        }
    }
}

#[cfg(test)]
mod prepared_evidence_tests {
    use super::*;
    use crate::match_observer_test_input::input;
    use serde_json::json;
    #[test]
    fn prepared_facts_are_mode_independent_and_policy_does_not_reparse() {
        let (t, c) = input();
        let prepared = prepare(&t, &c);
        let facts = compare_prepared(&prepared);
        assert_eq!(facts.runtime_delta_seconds, Some(7.));
        assert_eq!(facts.dimensions.runtime, Comparison::Conflict);
        assert_eq!(facts.proof_strength, ProofStrength::MetadataOnly);
        let before = assess_prepared(&prepared, MatchLevel::Flexible, MatchStage::Resolved);
        // Reusing a prepared input only applies policy to the same observed facts.
        assert_eq!(
            before,
            assess_prepared(&prepared, MatchLevel::Flexible, MatchStage::Resolved)
        );
        for stage in [MatchStage::Search, MatchStage::Resolved] {
            let strict = assess_prepared(&prepared, MatchLevel::Exact, stage);
            let flexible = assess_prepared(&prepared, MatchLevel::Flexible, stage);
            assert_eq!(strict.dimensions, flexible.dimensions);
            assert_eq!(strict.proof_strength, flexible.proof_strength);
            assert_eq!(strict.action, MatchAction::Reject);
            assert_eq!(
                flexible.action,
                if stage == MatchStage::Search {
                    MatchAction::Inspect
                } else {
                    MatchAction::Accept
                }
            );
        }
    }
    #[test]
    fn repeated_provider_fields_share_source_group_and_do_not_upgrade_proof() {
        let (t, mut c) = input();
        c.duration_seconds = Some(200.);
        let prepared = prepare(&t, &c);
        let groups = prepared
            .candidate
            .texts
            .iter()
            .map(|text| text.origin.source_group.as_str())
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(groups.len(), 1);
        assert_eq!(
            assess_prepared(&prepared, MatchLevel::Exact, MatchStage::Resolved).relationship,
            MatchRelationship::Exact
        );
        assert_eq!(
            compare_prepared(&prepared).proof_strength,
            ProofStrength::MetadataOnly
        );
        c.provider = "monochrome".into();
        c.id = "monochrome:123".into();
        c.source_metadata = Some(
            json!({"provider":"monochrome","trackId":"123","catalogTitle":"Song","artists":["Artist"],"artistCount":1}),
        );
        assert_eq!(
            compare_prepared(&prepare(&t, &c)).proof_strength,
            ProofStrength::MetadataOnly
        );
    }
    #[test]
    fn shared_identifiers_upgrade_proof_but_never_override_conflicting_fields() {
        let (mut t, mut c) = input();
        t.isrc = Some("USAAA2400001".into());
        c.source_metadata.as_mut().unwrap()["isrc"] = json!("USAAA2400001");
        let prepared = prepare(&t, &c);
        assert_eq!(
            compare_prepared(&prepared).proof_strength,
            ProofStrength::RecordingIdentifier
        );
        c.source_metadata.as_mut().unwrap()["artists"] = json!(["Wrong Artist"]);
        let a = assess(&t, &c, MatchLevel::Balanced, MatchStage::Resolved);
        assert_eq!(a.action, MatchAction::Reject);
        assert_ne!(a.proof_strength, ProofStrength::AudioFingerprint);
    }
    #[test]
    fn nested_semantic_conflicts_and_unknown_inner_annotations_survive_presentation() {
        let (t, mut c) = input();
        c.duration_seconds = Some(200.);
        for caption in [
            "Artist - Song (Live) (Original Mix) (Official Audio)",
            "Artist - Song (Original Mix) (Live)",
        ] {
            c.title = caption.into();
            let prepared = prepare(&t, &c);
            for level in [
                MatchLevel::Exact,
                MatchLevel::Balanced,
                MatchLevel::Flexible,
            ] {
                let a = assess_prepared(&prepared, level, MatchStage::Resolved);
                assert_eq!(a.action, MatchAction::Enrich, "{caption} {a:?}");
                assert!(a
                    .reasons
                    .contains(&MatchReason::ConflictingCandidateVersions));
            }
        }
        c.title = "Artist - Song [432Hz] (Live) (Official Audio)".into();
        let prepared = prepare(&t, &c);
        let facts = compare_prepared(&prepared);
        assert_eq!(facts.unresolved_annotations.len(), 1);
        assert_eq!(facts.unresolved_annotations[0].origin.field, "title");
        for level in [
            MatchLevel::Exact,
            MatchLevel::Balanced,
            MatchLevel::Flexible,
        ] {
            assert_ne!(
                assess_prepared(&prepared, level, MatchStage::Resolved).action,
                MatchAction::Accept
            );
        }
    }
    #[test]
    fn manual_identifier_observations_preserve_but_deactivate_overridden_values() {
        let (mut t, c) = input();
        t.isrc = Some("USAAA2400001".into());
        t.provenance =
            json!({"manualFields":{"isrc":true},"remoteCatalog":{"isrc":"USBBB2400002"}});
        let prepared = prepare(&t, &c);
        assert_eq!(prepared.request.identifiers.len(), 2);
        assert!(prepared
            .request
            .identifiers
            .iter()
            .any(|id| id.value == "USBBB2400002" && !id.active));
        assert!(!compare_prepared(&prepared).identifier_conflict);
    }
}

#[cfg(test)]
#[path = "recording_match_pattern_tests.rs"]
mod recording_match_pattern_tests;

#[cfg(test)]
#[path = "recording_match_parser_regressions.rs"]
mod parser_regressions;

#[cfg(test)]
mod local_verified_credit_override_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn verified_local_credit_override_preserves_structured_identity_guards() {
        let canonical = "The Bulgarian State Radio and Television Female Vocal Choir";
        let requested = Track {
            id: "spotify:aaaaaaaaaaaaaaaaaaaaaa".into(),
            provider: "spotify".into(),
            provider_id: "aaaaaaaaaaaaaaaaaaaaaa".into(),
            source_url: "https://open.spotify.com/track/aaaaaaaaaaaaaaaaaaaaaa".into(),
            title: "Mir Stanke Le".into(),
            artist: "Bulgarian State Television Female Choir".into(),
            duration_seconds: Some(190.0),
            isrc: Some("USNO18716511".into()),
            provenance: json!({"catalog":{"verified":true,"provider":"spotify","providerId":"aaaaaaaaaaaaaaaaaaaaaa","artistCount":1,"artists":[{"provider":"spotify","id":"bbbbbbbbbbbbbbbbbbbbbb","name":"Bulgarian State Television Female Choir"}]}}),
            ..Track::default()
        };
        let mut variant = requested.clone();
        variant.artist = canonical.into();
        let candidate = Candidate {
            id: "local:verified-file".into(),
            provider: "local".into(),
            url: "local:verified-file".into(),
            title: "Mir Stanke Le".into(),
            uploader: Some(canonical.into()),
            duration_seconds: Some(191.0),
            permission: "owned".into(),
            source_metadata: Some(
                json!({"track":"Mir Stanke Le","artist":canonical,"duration":191.0,"isrc":"USNO18716511","sourceMetadataOrigin":"registeredLocalAsset"}),
            ),
            ..Candidate::default()
        };
        let credits = vec![canonical.to_owned()];
        let assessed = assess_with_primary_credit_override_and_options(
            &variant,
            &candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
            &credits,
            &FlexibleMatchingOptions::default(),
        );
        assert_eq!(assessed.action, MatchAction::Accept, "{assessed:?}");
        assert_eq!(
            assessed.relationship,
            MatchRelationship::Exact,
            "{assessed:?}"
        );
        let mut unknown_title = variant.clone();
        unknown_title.title = "Mir Stanke Le (Harvest Song from Thrace)".into();
        let unresolved = assess_with_primary_credit_override_and_options(
            &unknown_title,
            &candidate,
            MatchLevel::Balanced,
            MatchStage::Resolved,
            &credits,
            &FlexibleMatchingOptions::default(),
        );
        assert_ne!(
            unresolved.action,
            MatchAction::Accept,
            "artist aliases do not authorize unknown title glosses: {unresolved:?}"
        );
        let mut wrong_version = candidate;
        wrong_version.title = "Mir Stanke Le (Remix)".into();
        wrong_version.source_metadata.as_mut().unwrap()["track"] = json!(wrong_version.title);
        assert_ne!(
            assess_with_primary_credit_override_and_options(
                &variant,
                &wrong_version,
                MatchLevel::Balanced,
                MatchStage::Resolved,
                &credits,
                &FlexibleMatchingOptions::default(),
            )
            .action,
            MatchAction::Accept
        );
    }

    #[test]
    fn live_2025_version_marker_without_requested_version_is_version_conflict() {
        let track = Track {
            id: "catalog:bel-ami".into(),
            provider: "musicbrainz".into(),
            provider_id: "bel-ami".into(),
            artist: "Lamomali".into(),
            title: "Bel ami".into(),
            album: Some("Lamomali".into()),
            duration_seconds: Some(228.0),
            ..Track::default()
        };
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
                "duration": 229.0,
                "identityMetadataUncertain": true
            })),
            ..Candidate::default()
        };
        let live_2025 = Candidate {
            id: "youtube:HjU4nGa-qnU".into(),
            provider: "youtube".into(),
            url: "https://www.youtube.com/watch?v=HjU4nGa-qnU".into(),
            title: "Bel ami (Live 2025)".into(),
            uploader: Some("Concert Uploads".into()),
            duration_seconds: Some(238.0),
            source_metadata: Some(json!({
                "provider": "youtube",
                "resolvedProviderId": "HjU4nGa-qnU",
                "sourceMetadataOrigin": "ytDlpCandidateMetadata",
                "track": "Bel ami (Live 2025)",
                "duration": 238.0
            })),
            ..Candidate::default()
        };
        assert!(!request_has_version_marker(&track));
        assert!(!candidate_has_version_marker(&track, &topic));
        assert!(candidate_has_version_marker(&track, &live_2025));

        for level in [MatchLevel::Exact, MatchLevel::Balanced] {
            for stage in [MatchStage::Search, MatchStage::Resolved] {
                let assessed = assess(&track, &live_2025, level, stage);
                assert_eq!(
                    assessed.action,
                    MatchAction::Reject,
                    "{level:?} {stage:?}: {assessed:?}"
                );
                assert!(
                    assessed.reasons.contains(&MatchReason::VersionConflict),
                    "{level:?} {stage:?}: {assessed:?}"
                );
                assert!(
                    assessed.reasons.contains(&MatchReason::RuntimeConflict),
                    "{level:?} {stage:?}: {assessed:?}"
                );
            }
        }
        // Even in Flexible search mode, an unrequested "(Live 2025)" candidate
        // must never be classed above Inspect / Alternative.
        let flex_search = assess_with_options(
            &track,
            &live_2025,
            MatchLevel::Flexible,
            MatchStage::Search,
            &FlexibleMatchingOptions {
                allow_other_performances: true,
                ..FlexibleMatchingOptions::default()
            },
        );
        assert!(
            flex_search.reasons.contains(&MatchReason::VersionConflict),
            "{flex_search:?}"
        );
        assert!(
            !matches!(
                flex_search.relationship,
                MatchRelationship::Exact | MatchRelationship::Probable
            ),
            "{flex_search:?}"
        );

        let flex_default = assess(&track, &live_2025, MatchLevel::Flexible, MatchStage::Search);
        assert_eq!(flex_default.action, MatchAction::Reject, "{flex_default:?}");
    }

    #[test]
    fn session_and_set_requested_titles_with_matching_candidate_have_no_conflict() {
        for (artist, title, candidate_title, duration) in [
            (
                "Gia Fu",
                "Salsa Clasica (vinyl session)",
                "Gia Fu - Salsa Clasica (vinyl session)",
                215.0,
            ),
            (
                "Gia Fu",
                "Sunset Grooves (Live Session)",
                "Gia Fu - Sunset Grooves (Live Session)",
                240.0,
            ),
            (
                "Fred again..",
                "Turn on the Lights again.. (ft. Future) [Live from Boiler Room]",
                "Fred again.. x Swedish House Mafia - Turn on the Lights again.. (ft. Future) [Live from Boiler Room]",
                268.0,
            ),
        ] {
            let request = Track {
                artist: artist.into(),
                title: title.into(),
                duration_seconds: Some(duration),
                ..Track::default()
            };
            let candidate = Candidate {
                id: "youtube:session0001".into(),
                provider: "youtube".into(),
                title: candidate_title.into(),
                uploader: Some(artist.into()),
                duration_seconds: Some(duration),
                source_metadata: Some(json!({
                    "provider": "youtube",
                    "artist": artist,
                    "channel": artist,
                })),
                ..Candidate::default()
            };
            for level in [MatchLevel::Exact, MatchLevel::Balanced, MatchLevel::Flexible] {
                for stage in [MatchStage::Search, MatchStage::Resolved] {
                    let assessed = assess(&request, &candidate, level, stage);
                    assert_ne!(
                        assessed.dimensions.version,
                        Comparison::Conflict,
                        "{title} @ {level:?} {stage:?}: {assessed:?}"
                    );
                    assert!(
                        !assessed.reasons.contains(&MatchReason::VersionConflict),
                        "{title} @ {level:?} {stage:?}: {assessed:?}"
                    );
                    assert_ne!(
                        assessed.action,
                        MatchAction::Reject,
                        "{title} @ {level:?} {stage:?}: {assessed:?}"
                    );
                }
            }
            assert!(!(!request_has_version_marker(&request)
                && candidate_has_version_marker(&request, &candidate)));
        }
    }
}

#[cfg(test)]
#[path = "recording_match_classical_tests.rs"]
mod classical_catalogue_tests;

#[cfg(test)]
#[path = "recording_match_same_release_tests.rs"]
mod same_release_tests;

#[cfg(test)]
#[path = "recording_match_separatorless_tests.rs"]
mod separatorless_tests;

#[cfg(test)]
mod stage_name_credit_tests {
    use super::*;
    use serde_json::json;

    const TITLE: &str = "Marion's Theme (from \"Raiders of the Lost Ark\")";

    fn request() -> Track {
        Track {
            id: "deezer:3356874201".into(),
            provider: "deezer".into(),
            provider_id: "3356874201".into(),
            title: TITLE.into(),
            artist: "Stjepan Hauser".into(),
            album: Some("Cinema".into()),
            duration_seconds: Some(246.0),
            isrc: Some("USQX92502433".into()),
            ..Track::default()
        }
    }

    fn flat(uploader: &str, duration: f64) -> Candidate {
        Candidate {
            provider: "youtube".into(),
            id: "youtube:7uIDR-fyH_4".into(),
            title: TITLE.into(),
            uploader: Some(uploader.into()),
            duration_seconds: Some(duration),
            source_metadata: Some(json!({
                "provider":"youtube","resolvedProviderId":"7uIDR-fyH_4",
                "sourceMetadataOrigin":"ytDlpCandidateMetadata",
                "uploader":uploader,"channel":uploader,"duration":duration
            })),
            ..Candidate::default()
        }
    }

    fn full(artists: &[&str], album: &str, distributor: Option<&str>, duration: f64) -> Candidate {
        Candidate {
            provider: "youtube".into(),
            id: "youtube:7uIDR-fyH_4".into(),
            title: TITLE.into(),
            uploader: Some("HAUSER".into()),
            duration_seconds: Some(duration),
            source_metadata: Some(json!({
                "provider":"youtube","resolvedProviderId":"7uIDR-fyH_4",
                "sourceMetadataOrigin":"ytDlpFullInfo",
                "track":TITLE,"artists":artists,"album":album,
                "youtubeGeneratedAlbum":album,
                "youtubeGeneratedDistributor":distributor,
                "uploader":"HAUSER","channel":"HAUSER","duration":duration
            })),
            ..Candidate::default()
        }
    }

    fn artists_of(candidate: &Candidate, level: MatchLevel, stage: MatchStage) -> MatchAssessment {
        assess(&request(), candidate, level, stage)
    }

    #[test]
    fn flat_row_is_only_an_inspectable_lead_never_accepted() {
        let a = artists_of(
            &flat("HAUSER", 246.0),
            MatchLevel::Balanced,
            MatchStage::Search,
        );
        assert_eq!(a.dimensions.artists, Comparison::Unknown, "{a:?}");
        assert_ne!(a.action, MatchAction::Accept, "{a:?}");
    }

    #[test]
    fn official_generated_recording_agrees_on_family_name_credit() {
        let ok = full(
            &["HAUSER", "London Symphony Orchestra"],
            "Cinema",
            Some("Masterworks"),
            246.0,
        );
        for level in [MatchLevel::Balanced, MatchLevel::Flexible] {
            let a = artists_of(&ok, level, MatchStage::Resolved);
            assert_eq!(a.dimensions.artists, Comparison::Agree, "{level:?} {a:?}");
            assert!(a
                .evidence
                .as_ref()
                .is_some_and(|evidence| evidence.stage_name_credit_match));
        }
        let negatives: Vec<(&str, Candidate)> = vec![
            (
                "different album",
                full(&["HAUSER"], "Another Album", Some("Masterworks"), 246.0),
            ),
            (
                "runtime 5 s off",
                full(&["HAUSER"], "Cinema", Some("Masterworks"), 251.0),
            ),
            (
                "not Provided to YouTube",
                full(&["HAUSER"], "Cinema", None, 246.0),
            ),
            (
                "another person with the family name",
                full(
                    &["HAUSER", "Dominik Hauser"],
                    "Cinema",
                    Some("Masterworks"),
                    246.0,
                ),
            ),
            (
                "credit is another name",
                full(&["ZAUBER"], "Cinema", Some("Masterworks"), 246.0),
            ),
        ];
        for (name, candidate) in negatives {
            let a = artists_of(&candidate, MatchLevel::Balanced, MatchStage::Resolved);
            assert_ne!(a.dimensions.artists, Comparison::Agree, "{name}: {a:?}");
            assert!(
                !a.evidence
                    .as_ref()
                    .is_some_and(|e| e.stage_name_credit_match),
                "{name}"
            );
        }
        // The credit is the request's first name, not its family name.
        let mut first = request();
        first.artist = "Hauser Stjepan".into();
        let a = assess(&first, &ok, MatchLevel::Balanced, MatchStage::Resolved);
        assert_ne!(a.dimensions.artists, Comparison::Agree, "{a:?}");
        // A single-word request artist has no family name to match.
        let mut single = request();
        single.artist = "Cher".into();
        let a = assess(&single, &ok, MatchLevel::Balanced, MatchStage::Resolved);
        assert_ne!(a.dimensions.artists, Comparison::Agree, "{a:?}");
    }
}
