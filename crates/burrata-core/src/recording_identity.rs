//! Shared interpretation of provider evidence. Identifiers locate recordings;
//! they do not authorize an upload, a different performance, or a stream URL.
use crate::models::Track;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

/// Preserve declared performer boundaries only when the complete ordered credit
/// still renders as this track's current artist text. This is grouping evidence,
/// never a declaration that all performer credits or recording identity are known.
pub fn declared_credit_names(track: &Track) -> Option<Vec<String>> {
    let mut rows = None;
    for value in [
        &track.provenance["artistCredits"],
        &track.provenance["catalog"]["artists"],
        &track.provenance["remoteCatalog"]["artistRefs"],
    ] {
        match value {
            Value::Null => continue,
            Value::Array(values) if values.is_empty() => continue,
            Value::Array(values) if values.len() <= 32 => {
                rows = Some(values);
                break;
            }
            _ => return None,
        }
    }
    let rows = rows?;
    let mut names = Vec::new();
    let mut joined = String::new();
    let mut has_join = false;
    for row in rows {
        if row["role"]
            .as_str()
            .is_some_and(|role| !is_performer_credit_role(role))
        {
            return None;
        }
        let name = row["name"]
            .as_str()
            .or_else(|| row["creditedAs"].as_str())?
            .trim();
        if name.is_empty() || name.len() > 512 || name.chars().any(char::is_control) {
            return None;
        }
        let join = row["joinPhrase"]
            .as_str()
            .or_else(|| row["joinphrase"].as_str());
        has_join |= join.is_some();
        joined.push_str(name);
        joined.push_str(join.unwrap_or_default());
        names.push(name.to_owned());
    }
    let expected = crate::matching::normalize_single_artist_name(&track.artist);
    let agrees = crate::matching::normalize_single_artist_name(&joined) == expected
        || (!has_join
            && [", ", " & ", " and "].iter().any(|separator| {
                crate::matching::normalize_single_artist_name(&names.join(separator)) == expected
            }));
    agrees.then_some(names)
}

pub use crate::credit_roles::{
    is_guest_performer_role, is_non_performer_credit_role, is_performer_credit_role,
    is_primary_performer_role, normalize_credit_role,
};

/// Pure, source-scoped mapping of exact ordered provider credits to one fully
/// observed caption rendering. Discovery constructs this only after validating
/// the source authority and every owner profile; the scorer stays independent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedArtistCreditSetVariant {
    pub provider: String,
    pub evidence_scope: String,
    pub release_id: String,
    pub artist_ids: Vec<String>,
    pub requested_credits: Vec<String>,
    pub candidate_credits: Vec<String>,
}

/// Return catalog-verified MB `(track number, disc number)` values when the
/// caller has not manually overridden each field. Printed nonnumeric MB track
/// numbers remain intact in provenance and never become numeric ordinals.
pub fn trusted_musicbrainz_ordinals(track: &Track) -> (Option<u32>, Option<u32>) {
    if track.provider != "catalog"
        || track.provenance["sourceKind"] != "catalog"
        || track.provenance["catalogProvider"] != "musicbrainz"
    {
        return (None, None);
    }
    let Some(release_id) = track.provenance["releaseId"].as_str() else {
        return (None, None);
    };
    if !valid_musicbrainz_id(release_id)
        || track.source_url != format!("https://musicbrainz.org/release/{release_id}")
        || track.provenance["sourceUrl"].as_str() != Some(track.source_url.as_str())
    {
        return (None, None);
    }
    let track_number = if track.provenance["manualFields"]["trackNumber"] == true {
        None
    } else {
        track.track_number.or_else(|| {
            let position = if track.provenance.get("trackPositionOrdinal").is_some() {
                track.provenance["trackPositionOrdinal"].as_u64()
            } else {
                track.provenance["trackPosition"]
                    .as_str()
                    .and_then(|position| position.parse::<u64>().ok())
            }?;
            u32::try_from(position).ok()
        })
    };
    let disc_number = if track.provenance["manualFields"]["discNumber"] == true {
        None
    } else {
        track.disc_number.or_else(|| {
            let position = if track.provenance.get("sourceMediumPosition").is_some() {
                track.provenance["sourceMediumPosition"].as_u64()
            } else {
                track.provenance["mediumPosition"].as_u64()
            }?;
            u32::try_from(position).ok()
        })
    };
    (
        track_number.filter(|number| *number > 0),
        disc_number.filter(|number| *number > 0),
    )
}

fn valid_musicbrainz_id(value: &str) -> bool {
    let parts = value.split('-').collect::<Vec<_>>();
    parts.len() == 5
        && [8, 4, 4, 4, 12].iter().zip(parts).all(|(length, part)| {
            part.len() == *length && part.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
}

/// Parsing behavior is versioned alongside evaluator/cache semantics.
pub const PARSER_VERSION: &str = "10";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum AnnotationKind {
    Presentation,
    EstablishedLabel,
    SemanticVersion,
    FeaturedCredit,
    Soundtrack,
    Unresolved,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TextSpan {
    pub start: usize,
    pub end: usize,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TextAnnotation {
    /// Byte offsets into ParsedRecordingText.original, always UTF-8 boundaries.
    pub span: TextSpan,
    pub content_span: TextSpan,
    pub kind: AnnotationKind,
    pub value: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ParsedRecordingText {
    pub original: String,
    pub base_title: String,
    pub base_span: TextSpan,
    pub normalized_title_key: Option<String>,
    pub annotations: Vec<TextAnnotation>,
    /// True when the bounded parser deliberately left input uninterpreted.
    pub parsing_incomplete: bool,
}
impl ParsedRecordingText {
    /// Remove recognized suffix annotations while preserving literal/unknown
    /// title text and its spelling. Every consumer uses the same parsed spans,
    /// so annotation order cannot change the work/title being compared.
    pub fn title_without_recognized_annotations(&self) -> String {
        if self.parsing_incomplete {
            return self.original.clone();
        }
        let mut title = self.original.clone();
        for annotation in self.annotations.iter().rev() {
            if annotation.kind != AnnotationKind::Unresolved {
                title.replace_range(annotation.span.start..annotation.span.end, "");
            }
        }
        title.trim().to_owned()
    }

    pub fn semantic_versions(&self) -> impl Iterator<Item = &str> {
        self.annotations
            .iter()
            .filter(|a| a.kind == AnnotationKind::SemanticVersion)
            .map(|a| a.value.as_str())
    }

    pub fn soundtrack_work_keys(&self) -> impl Iterator<Item = String> + '_ {
        self.annotations
            .iter()
            .filter(|annotation| annotation.kind == AnnotationKind::Soundtrack)
            .filter_map(|annotation| soundtrack_work(&annotation.value))
            .map(crate::matching::normalize_title_ignoring_intraword_apostrophes)
            .filter(|key| !key.is_empty())
    }
}
/// Parse every trailing annotation without discarding unknown text or its span.
/// Peeling an unknown group exposes inner observations, but does not authorize
/// removal for title comparison: callers must retain its unresolved evidence.
pub fn parse_recording_text(value: &str) -> ParsedRecordingText {
    let mut result = ParsedRecordingText {
        original: value.to_owned(),
        base_title: value.trim().to_owned(),
        base_span: TextSpan {
            start: value.len() - value.trim_start().len(),
            end: value.trim_end().len(),
        },
        normalized_title_key: None,
        annotations: Vec::new(),
        parsing_incomplete: value.len() > 2048,
    };
    if !result.parsing_incomplete {
        let mut remaining = value.trim_end();
        for _ in 0..16 {
            let tags = trailing_promotion_tags(remaining);
            let annotation = tags
                .or_else(|| crate::matching::split_balanced_trailing_parenthetical(remaining))
                .or_else(|| crate::matching::split_balanced_trailing_square_group(remaining))
                .or_else(|| trailing_delimited_presentation(remaining))
                .or_else(|| trailing_dash_version(remaining))
                .or_else(|| trailing_feature_credit(remaining));
            let Some((base, label)) = annotation else {
                break;
            };
            let label_key = crate::matching::normalize(label);
            let parsed = parse_title(remaining);
            let kind = if tags.is_some()
                || is_presentation_label(label)
                || is_display_runtime_label(label)
            {
                AnnotationKind::Presentation
            } else if parsed.version.is_some()
                || matches!(
                    label_key.as_str(),
                    "original vocal" | "original mix" | "album version" | "main version"
                )
            {
                AnnotationKind::SemanticVersion
            } else if parsed.featured_credit.is_some() {
                AnnotationKind::FeaturedCredit
            } else if parsed.soundtrack.is_some() {
                AnnotationKind::Soundtrack
            } else {
                AnnotationKind::Unresolved
            };
            // Both helpers return borrowed slices of the original UTF-8 input.
            let content_start = label.as_ptr() as usize - value.as_ptr() as usize;
            let base_end = base.as_ptr() as usize - value.as_ptr() as usize + base.len();
            result.annotations.push(TextAnnotation {
                span: TextSpan {
                    start: base_end,
                    end: remaining.len(),
                },
                content_span: TextSpan {
                    start: content_start,
                    end: content_start + label.len(),
                },
                kind,
                value: if kind == AnnotationKind::FeaturedCredit {
                    parsed
                        .featured_credit
                        .unwrap_or_else(|| label.trim().to_owned())
                } else {
                    label.trim().to_owned()
                },
            });
            remaining = base.trim_end();
            result.base_title = remaining.trim().to_owned();
            result.base_span.end = remaining.len();
        }
        if result.annotations.len() == 16 {
            result.parsing_incomplete =
                crate::matching::split_balanced_trailing_parenthetical(remaining).is_some()
                    || crate::matching::split_balanced_trailing_square_group(remaining).is_some()
                    || trailing_delimited_presentation(remaining).is_some()
                    || trailing_dash_version(remaining).is_some()
                    || trailing_feature_credit(remaining).is_some()
                    || trailing_promotion_tags(remaining).is_some();
        }
        result.annotations.reverse();
    }
    result.base_span.start = result.base_span.start.min(result.base_span.end);
    if value.len() > 2048 {
        return result;
    }
    let key = crate::matching::normalize_title_ignoring_intraword_apostrophes(&result.base_title);
    result.normalized_title_key = (!key.is_empty()).then_some(key);
    result
}

const CAPTION_DASHES: [&str; 3] = [" - ", " – ", " — "];

fn split_presentation<'a>(value: &'a str, separator: &str) -> Option<(&'a str, &'a str)> {
    let (base, label) = value.rsplit_once(separator)?;
    (!base.trim().is_empty()
        && label.split_whitespace().nth(1).is_some()
        && is_presentation_label(label))
    .then_some((base, label))
}

/// A pipe only peels after a dash-delimited caption with an artist and title.
/// A caption such as "Artist | Official Video" might name a real track.
pub(crate) fn trailing_pipe_presentation(value: &str) -> Option<(&str, &str)> {
    split_presentation(value, " | ").filter(|(base, _)| {
        CAPTION_DASHES.iter().any(|dash| {
            base.split_once(dash)
                .is_some_and(|(left, right)| !left.trim().is_empty() && !right.trim().is_empty())
        })
    })
}

/// One-word labels can also be track titles after a spaced dash.
fn trailing_delimited_presentation(value: &str) -> Option<(&str, &str)> {
    CAPTION_DASHES
        .into_iter()
        .find_map(|separator| split_presentation(value, separator))
        .or_else(|| trailing_pipe_presentation(value))
}

fn trailing_promotion_tags(value: &str) -> Option<(&str, &str)> {
    let (base, tags) = value.rsplit_once(" - ")?;
    if !tags.starts_with('#') {
        return None;
    }
    let mut tokens = tags.split_whitespace();
    let is_promotion = |token: &str| {
        token.strip_prefix('#').is_some_and(|tag| {
            let folded = tag.to_ascii_lowercase();
            !tag.is_empty()
                && tag.len() <= 64
                && tag.chars().all(|ch| ch.is_alphanumeric() || ch == '_')
                && ![
                    "mix",
                    "edit",
                    "version",
                    "live",
                    "cover",
                    "acoustic",
                    "instrumental",
                    "capella",
                    "cappella",
                    "remaster",
                    "sped",
                    "slowed",
                    "demo",
                    "dub",
                    "karaoke",
                    "bootleg",
                    "mashup",
                    "rework",
                    "remake",
                    "nightcore",
                    "feat",
                ]
                .iter()
                .any(|word| folded.contains(word))
        })
    };
    // A separate tag list after an explicit version is a common upload
    // caption. Keep tags that could name a distinct recording or edition.
    (tokens.next().is_some_and(is_promotion)
        && tokens.next().is_some_and(is_promotion)
        && tokens.all(is_promotion)
        && parse_title(base).version.is_some())
    .then_some((base, tags))
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum EvidenceAuthority {
    RequestMetadata,
    ProviderCatalog,
    ProviderMetadata,
    UploaderCaption,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceOrigin {
    pub field: String,
    /// Repeated representations of one source retain the same group, and are
    /// never counted as independent corroboration merely because fields differ.
    pub source_group: String,
    pub authority: EvidenceAuthority,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TextObservation {
    pub origin: EvidenceOrigin,
    pub parsed: ParsedRecordingText,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationObservation {
    pub origin: EvidenceOrigin,
    pub annotation: TextAnnotation,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PerformerObservation {
    pub origin: EvidenceOrigin,
    pub name: String,
    pub normalized_key: Option<String>,
    pub role: String,
    pub complete: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DurationObservation {
    pub origin: EvidenceOrigin,
    pub seconds: f64,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct IdentifierObservation {
    pub origin: EvidenceOrigin,
    pub kind: String,
    pub value: String,
    pub active: bool,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PreparedRecordingEvidence {
    pub texts: Vec<TextObservation>,
    pub performers: Vec<PerformerObservation>,
    pub identifiers: Vec<IdentifierObservation>,
    pub durations: Vec<DurationObservation>,
}

/// Every ISRC a track is known by.
pub fn known_isrcs(track: &Track) -> std::collections::BTreeSet<String> {
    track.provenance["catalog"]["isrcs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
        .chain(track.isrc.as_deref())
        .filter_map(normalize_isrc)
        .collect()
}

/// The ISRC of `wanted` names another recording than `found`. Without a code nothing is known.
pub fn another_isrc(wanted: &Track, found: &Track) -> bool {
    let known = known_isrcs(found);
    wanted
        .isrc
        .as_deref()
        .and_then(normalize_isrc)
        .is_some_and(|isrc| !known.is_empty() && !known.contains(&isrc))
}

pub fn normalize_isrc(value: &str) -> Option<String> {
    let value = value.trim();
    // Accept the standard printed XX-XXX-YY-NNNNN form, not arbitrary punctuation.
    let code = if value.len() == 15
        && value.as_bytes()[2] == b'-'
        && value.as_bytes()[6] == b'-'
        && value.as_bytes()[9] == b'-'
    {
        value.replace('-', "")
    } else {
        value.to_owned()
    }
    .to_ascii_uppercase();
    let b = code.as_bytes();
    (b.len() == 12
        && b[..2].iter().all(u8::is_ascii_alphabetic)
        && b[2..5].iter().all(u8::is_ascii_alphanumeric)
        && b[5..].iter().all(u8::is_ascii_digit))
    .then_some(code)
}

/// Invalid strings never count as matching identifiers.
pub fn same_isrc(a: &str, b: &str) -> bool {
    normalize_isrc(a)
        .zip(normalize_isrc(b))
        .is_some_and(|(a, b)| a == b)
}

/// Accent folding is a search/album comparison aid, never an identity proof.
pub fn search_fold(value: &str) -> String {
    crate::matching::normalize(&without_latin_accents(value))
}

pub fn title_search_fold(value: &str) -> String {
    crate::matching::normalize_title_ignoring_intraword_apostrophes(&without_latin_accents(value))
}

pub fn artist_search_fold(value: &str) -> String {
    crate::matching::normalize_single_artist_name(&without_latin_accents(value))
}

fn without_latin_accents(value: &str) -> String {
    let decomposed = icu_normalizer::DecomposingNormalizerBorrowed::new_nfd().normalize(value);
    decomposed
        .chars()
        .filter(|c| !('\u{0300}'..='\u{036f}').contains(c))
        .collect()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RecognitionIdentifiers {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isrc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shazam_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apple_music_url: Option<String>,
}
impl RecognitionIdentifiers {
    pub fn from_songrec(track: &Value) -> Self {
        let mut result = Self {
            isrc: track["isrc"].as_str().and_then(normalize_isrc),
            shazam_id: track["key"]
                .as_str()
                .filter(|s| numeric_id(s))
                .map(str::to_owned),
            apple_music_url: None,
        };
        // Only explicit catalog links are retained. Artwork names and Shazam IDs
        // must never be interpreted as Apple recording IDs.
        for option in track["hub"]["options"]
            .as_array()
            .into_iter()
            .flatten()
            .take(16)
        {
            for action in option["actions"].as_array().into_iter().flatten().take(16) {
                if let Some(url) = action["uri"].as_str().and_then(apple_music_url) {
                    result.apple_music_url = Some(url);
                    return result;
                }
            }
        }
        result
    }
}
fn numeric_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit())
}
fn apple_music_url(s: &str) -> Option<String> {
    if s.len() > 2048 {
        return None;
    }
    let u = url::Url::parse(s).ok()?;
    if u.scheme() != "https"
        || u.host_str() != Some("music.apple.com")
        || !u.username().is_empty()
        || u.password().is_some()
        || u.port().is_some()
    {
        return None;
    }
    let song = u.path().split('/').any(|part| part == "song")
        && u.path_segments()?.next_back().is_some_and(numeric_id);
    let album_song = u.path().split('/').any(|part| part == "album")
        && u.query_pairs().any(|(k, v)| k == "i" && numeric_id(&v));
    (song || album_song).then(|| u.into())
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RecordingCredit {
    pub name: String,
    pub role: String,
    pub provider_id: Option<String>,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingIdentity {
    pub isrc: Option<String>,
    pub identifier_conflict: bool,
    pub credits: Vec<RecordingCredit>,
    pub credits_complete: bool,
    pub credits_uncertain: bool,
    pub recording_id: Option<String>,
    pub work_ids: Vec<String>,
    pub release_group_id: Option<String>,
    pub album_id: Option<String>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
}
impl RecordingIdentity {
    pub fn from_track(track: &Track) -> Self {
        let p = &track.provenance;
        let codes: BTreeSet<_> = [
            track.isrc.as_deref(),
            p["remoteCatalog"]["isrc"].as_str(),
            p["recordingContext"]["isrc"].as_str(),
            p["recognitionIdentifiers"]["isrc"].as_str(),
        ]
        .into_iter()
        .enumerate()
        .filter(|(index, _)| *index == 0 || p["manualFields"]["isrc"] != true)
        .filter_map(|(_, value)| value)
        .filter_map(normalize_isrc)
        .collect();
        let credit_sources = [
            (
                &p["catalog"]["artists"],
                p["catalog"]["artistCount"].as_u64(),
            ),
            (
                &p["remoteCatalog"]["artistRefs"],
                p["remoteCatalog"]["artistCount"].as_u64(),
            ),
            (&p["artistCredits"], None),
        ];
        let mut refs = None;
        let mut declared_credit_count = None;
        let mut malformed_credit_source = false;
        for (value, count) in credit_sources {
            match value {
                Value::Null => continue,
                Value::Array(rows) if rows.is_empty() => continue,
                Value::Array(rows) if rows.len() <= 32 => {
                    refs = Some(rows);
                    declared_credit_count = count;
                    break;
                }
                _ => {
                    malformed_credit_source = true;
                    break;
                }
            }
        }
        let mut credits = Vec::new();
        let mut complete = refs.is_some() && !malformed_credit_source;
        let mut credits_uncertain = malformed_credit_source;
        for r in refs.into_iter().flatten().take(32) {
            let name = r["name"].as_str().filter(|s| {
                !s.trim().is_empty() && s.len() <= 512 && !s.chars().any(char::is_control)
            });
            let role = match r.get("role") {
                None | Some(Value::Null) => Some("artist"),
                Some(Value::String(role)) if !role.trim().is_empty() => Some(role.as_str()),
                Some(Value::String(_))
                    if crate::legacy_discogs_credit::is_legacy_discogs_roleless_primary_credit(
                        track, r,
                    ) =>
                {
                    Some("artist")
                }
                Some(_) => None,
            };
            if let (Some(name), Some(role)) = (name, role) {
                credits.push(RecordingCredit {
                    name: name.to_owned(),
                    role: role.to_owned(),
                    provider_id: r["id"]
                        .as_str()
                        .or_else(|| r["artist"]["id"].as_str())
                        .map(str::to_owned),
                });
            } else {
                complete = false;
                credits_uncertain = true;
            }
        }
        if declared_credit_count.is_some_and(|n| n != credits.len() as u64) {
            complete = false;
            credits_uncertain = true;
        }
        // A provider's artist list is not necessarily a closed-world performer
        // credit set. A matching recording ID only binds identity; it does not
        // claim that the artist-credit list contains every performer.
        let catalog = &p["catalog"];
        let source_recording_id = catalog["recordingId"]
            .as_str()
            .or_else(|| p["recordingId"].as_str());
        let requested_recording_id = track
            .provider_id
            .strip_prefix("musicbrainz:")
            .unwrap_or(&track.provider_id);
        let exact_verified_source = catalog["verified"] == true
            && source_recording_id == Some(requested_recording_id)
            && catalog["provider"].as_str().is_some_and(|provider| {
                provider == track.provider
                    || provider == "musicbrainz" && track.provider == "catalog"
            });
        // MusicBrainz artist credits describe the release's artist-credit
        // rendering. They do not assert that every performer is listed.
        // Completeness requires a separate explicit declaration bound to this
        // verified recording.
        complete &= exact_verified_source && catalog["performerCreditsComplete"] == true;
        // Contributor roles inform search; they never stand in for performer credits.
        for relation in p["recordingRelations"]
            .as_array()
            .into_iter()
            .flatten()
            .take(64)
        {
            if let (Some(role), Some(name)) = (
                relation["type"].as_str(),
                relation["artist"]["name"].as_str(),
            ) {
                if matches!(
                    role,
                    "composer" | "conductor" | "orchestra" | "instrument" | "vocal" | "performer"
                ) && !name.trim().is_empty()
                    && name.len() <= 512
                {
                    credits.push(RecordingCredit {
                        name: name.to_owned(),
                        role: role.to_owned(),
                        provider_id: relation["artist"]["id"].as_str().map(str::to_owned),
                    });
                }
            }
        }
        let bounded = |v: &Value| {
            v.as_str()
                .filter(|s| !s.is_empty() && s.len() <= 256)
                .map(str::to_owned)
        };
        Self {
            isrc: (codes.len() == 1).then(|| codes.iter().next().unwrap().clone()),
            identifier_conflict: codes.len() > 1,
            credits,
            credits_complete: complete,
            credits_uncertain,
            recording_id: bounded(&p["recordingId"]),
            work_ids: p["recordingRelations"]
                .as_array()
                .into_iter()
                .flatten()
                .take(64)
                .filter_map(|relation| relation["work"]["id"].as_str())
                .filter(|id| uuid::Uuid::parse_str(id).is_ok())
                .map(str::to_owned)
                .collect(),
            release_group_id: bounded(&p["releaseGroupId"]),
            album_id: bounded(&p["recordingContext"]["albumId"]),
            track_number: track.track_number,
            disc_number: track.disc_number,
        }
    }
}

/// Return the single ISRC available for catalog lookup. Search rows can copy
/// the first code from a catalog recording with multiple ISRCs, so reconcile
/// it with the entire catalog list before choosing a recording automatically.
pub fn catalog_lookup_isrc(track: &Track) -> Option<String> {
    let identity = RecordingIdentity::from_track(track);
    if identity.identifier_conflict {
        return None;
    }
    if track.provenance["manualFields"]["isrc"] == true {
        return identity.isrc;
    }
    let mut codes = track.provenance["catalog"]["isrcs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(normalize_isrc)
        .chain(identity.isrc)
        .collect::<BTreeSet<_>>();
    (codes.len() == 1).then(|| codes.pop_first()).flatten()
}

/// Promote compatible nested evidence without changing user-entered tags.
pub fn hydrate_identifiers(track: &mut Track) {
    if track.provenance["manualFields"]["isrc"] == true {
        return;
    }
    let identity = RecordingIdentity::from_track(track);
    if !identity.identifier_conflict {
        if let Some(code) = identity.isrc {
            track.isrc = Some(code);
        }
    }
}

pub fn placeholder_title(title: &str) -> bool {
    matches!(
        crate::matching::normalize(title).as_str(),
        "unknown" | "data track" | "untitled data track"
    )
}

/// Complete album timeline correspondence. A caller must additionally bind
/// album IDs, artists, titles and target recording; durations alone prove nothing.
pub fn complete_album_timeline(left: &[f64], right: &[f64]) -> Option<Vec<usize>> {
    if !(8..=50).contains(&left.len())
        || left.len() != right.len()
        || left
            .iter()
            .chain(right)
            .any(|d| !d.is_finite() || !(1.0..=600.0).contains(d))
    {
        return None;
    }
    let mut used = BTreeSet::new();
    left.iter()
        .map(|a| {
            let hits: Vec<_> = right
                .iter()
                .enumerate()
                .filter(|(_, b)| (*a - **b).abs() <= 0.01)
                .map(|(i, _)| i)
                .collect();
            if hits.len() != 1 || !used.insert(hits[0]) {
                return None;
            }
            Some(hits[0])
        })
        .collect()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedRecordingTitle {
    pub title: String,
    pub featured_credit: Option<String>,
    pub version: Option<String>,
    pub soundtrack: Option<String>,
}
fn soundtrack_work(label: &str) -> Option<&str> {
    let trimmed = label.trim();
    if !trimmed
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("from "))
    {
        return None;
    }
    let rest = trimmed[5..].trim();
    for (open, close) in [("\"", "\""), ("'", "'"), ("“", "”"), ("‘", "’")] {
        if let Some(inner) = rest
            .strip_prefix(open)
            .and_then(|value| value.strip_suffix(close))
        {
            let inner = inner.trim();
            if !inner.is_empty() {
                return Some(inner);
            }
        }
    }
    None
}
fn game_level_difficulty(base: &str, label: &str) -> bool {
    let lower = base.trim().to_ascii_lowercase();
    let Some(after_level) = lower.strip_prefix("level ") else {
        return false;
    };
    let digit_count = after_level.chars().take_while(char::is_ascii_digit).count();
    if digit_count == 0 {
        return false;
    }
    let remainder = after_level[digit_count..].trim_start();
    let has_separator = remainder.starts_with('-') || remainder.starts_with(':');
    // Catalogs commonly omit the punctuation used by the original game
    // caption ("Level 2 Miami") while retaining the same level/work token.
    // This remains a contextual rule: it only classifies a trailing known
    // difficulty label on a numbered-level title.
    let work = remainder
        .strip_prefix('-')
        .or_else(|| remainder.strip_prefix(':'))
        .unwrap_or(remainder)
        .trim();
    if work.is_empty()
        || (!has_separator && !crate::matching::normalize(label).ends_with(" difficulty"))
    {
        return false;
    }
    let mut difficulty = crate::matching::normalize(label);
    if let Some(prefix) = difficulty.strip_suffix(" difficulty") {
        difficulty = prefix.to_owned();
    }
    matches!(
        difficulty.as_str(),
        "easy" | "normal" | "hard" | "insane" | "expert" | "nightmare" | "extreme"
    )
}
/// Only explicit trailing labels are split. Work/movement names, dedications,
/// ambiguous parentheses, and ordinary hyphenated titles remain intact.
pub fn parse_title(value: &str) -> ParsedRecordingTitle {
    let mut result = ParsedRecordingTitle {
        title: value.to_owned(),
        featured_credit: None,
        version: None,
        soundtrack: None,
    };
    if value.len() > 2048 {
        return result;
    }
    if let Some((base, label)) = crate::matching::split_balanced_trailing_parenthetical(value) {
        if game_level_difficulty(base, label) {
            result.title = base.trim().to_owned();
            result.version = Some(label.trim().to_owned());
            return result;
        }
    }
    let bracketed = crate::matching::split_balanced_trailing_parenthetical(value)
        .or_else(|| crate::matching::split_balanced_trailing_square_group(value));
    if let Some((base, label)) = bracketed {
        if let Some(credit) = bracketed_feature_credit(label) {
            result.title = base.trim().to_owned();
            result.featured_credit = Some(credit.to_owned());
        } else if let Some(work) = soundtrack_work(label) {
            result.title = base.trim().to_owned();
            result.soundtrack = Some(work.to_owned());
        } else if explicit_recording_version(label) {
            result.title = base.trim().to_owned();
            result.version = Some(label.to_owned());
        }
    }
    // Some provider titles encode a mix with a spaced dash instead of
    // parentheses. Require a spaced delimiter and explicit edition wording.
    if result.featured_credit.is_none() && result.soundtrack.is_none() && result.version.is_none() {
        if let Some((base, label)) = trailing_dash_version(value) {
            result.title = base.trim().to_owned();
            result.version = Some(label.trim().to_owned());
        }
    }
    let has_unparsed_trailing_group =
        crate::matching::split_balanced_trailing_parenthetical(&result.title).is_some()
            || crate::matching::split_balanced_trailing_square_group(&result.title).is_some();
    if result.featured_credit.is_none()
        && result.version.is_none()
        && result.soundtrack.is_none()
        && !has_unparsed_trailing_group
    {
        if let Some((base, credit)) = trailing_feature_credit(&result.title) {
            // Own both slices before replacing the String they borrow from.
            let base = base.trim().to_owned();
            let credit = credit.trim().to_owned();
            result.title = base;
            result.featured_credit = Some(credit);
        }
    }
    result
}

fn bracketed_feature_credit(label: &str) -> Option<&str> {
    let separator = |c: char| c.is_whitespace() || matches!(c, ':' | '：' | '-' | '–' | '—');
    let normalizer = icu_normalizer::ComposingNormalizerBorrowed::new_nfkc();
    label
        .char_indices()
        .filter(|(_, character)| separator(*character))
        .take(5)
        .find_map(|(end, _)| {
            let marker = normalizer.normalize(label[..end].trim()).to_lowercase();
            if !matches!(
                marker.as_str(),
                "featuring" | "feat." | "feat" | "ft." | "ft" | "w/" | "при участии"
            ) {
                return None;
            }
            let credit = label[end..].trim_start_matches(separator).trim_end();
            (!credit.is_empty()).then_some(credit)
        })
}

pub fn is_presentation_label(label: &str) -> bool {
    let normalized = crate::matching::normalize(label);
    if is_known_presentation_label(&normalized) {
        return true;
    }
    // Uploads often decorate a known presentation label with a picture or
    // sound quality marker: "Official HD Video", "Official Video 4K",
    // "Audio HQ", or the marker alone ("HD"). Such markers describe the
    // upload, never the recording. Only the fixed marker words are removed;
    // anything else (remaster, live, remix, ...) stays recording evidence.
    let words = normalized.split(' ').collect::<Vec<_>>();
    let kept = words
        .iter()
        .copied()
        .filter(|word| !is_upload_quality_marker(word))
        .collect::<Vec<_>>();
    if kept.len() == words.len() {
        return false;
    }
    kept.is_empty() || is_known_presentation_label(&kept.join(" "))
}

/// A bracketed display clock ("(4:26)", or "((4:26))" from imports that
/// wrapped an already parenthesized runtime) is catalog timing, never part of
/// the title or an edition label.
fn is_display_runtime_label(label: &str) -> bool {
    let label = label.trim();
    crate::matching::parse_runtime_only_version(label).is_some()
        || crate::matching::parse_runtime_only_version(&format!("({label})")).is_some()
}

fn is_upload_quality_marker(word: &str) -> bool {
    matches!(
        word,
        "hd" | "hq" | "uhd" | "4k" | "8k" | "1080p" | "720p" | "2160p" | "60fps"
    )
}

fn is_known_presentation_label(normalized: &str) -> bool {
    matches!(
        normalized,
        "audio"
            | "official audio"
            | "official audio release"
            | "audio oficial"
            | "official video"
            | "official music video"
            | "official lyric video"
            | "official lyrics video"
            | "lyric video"
            | "lyrics video"
            | "lyrics"
            | "official visualizer"
            | "visualizer"
            | "video oficial"
            | "vídeo oficial"
            | "clip officiel"
            | "vidéo officielle"
            | "официальный клип"
            | "공식 뮤직비디오"
            | "官方mv"
            | "官方 mv"
            // Lyrics and music-video presentations in the conventions of
            // K-pop, J-pop, C-pop and Latin uploads. Like "lyrics" and
            // "official video" above, they describe the upload, not the
            // recording; live, remix or cover wording stays evidence.
            | "가사"
            | "가사 lyrics"
            | "lyrics 가사"
            | "한글 가사"
            | "뮤직비디오"
            | "mv"
            | "m v"
            | "official mv"
            | "official m v"
            | "歌詞"
            | "歌词"
            | "歌詞付き"
            | "lyrics 歌詞"
            | "歌詞 lyrics"
            | "letra"
            | "letra lyrics"
            | "lyrics letra"
            | "paroles"
            | "lyrics paroles"
            | "paroles lyrics"
    )
}

/// Shared semantic label vocabulary. Delimiter handling is separate from
/// classification, and unknown labels remain literal evidence.
fn is_lyric_presentation(label: &str) -> bool {
    ["lyrics", "lyric video", "official lyric video"]
        .iter()
        .any(|known| label.trim().eq_ignore_ascii_case(known))
}

fn is_video_version(label: &str) -> bool {
    // A presentation tag may share the same parenthetical group as an
    // explicitly named video edition. Preserve the edition; unknown modifiers
    // (including live/remix qualifiers) must remain literal evidence.
    let label = spaced_dashes(label)
        .last()
        .filter(|(_, end)| is_lyric_presentation(&label[*end..]))
        .map_or(label, |(start, _)| &label[..start]);
    matches!(
        crate::recording_identity::search_fold(label).as_str(),
        "video version" | "version video" | "version videoclip" | "videoclip version"
    )
}

fn localized_version_key(label: &str) -> Option<String> {
    let base = match label {
        "en vivo"
        | "ao vivo"
        | "en directo"
        | "en concert"
        | "ライブ"
        | "ライヴ"
        | "ライブ版"
        | "라이브"
        | "라이브 버전"
        | "现场版"
        | "現場版"
        | "концертная версия" => "live",
        "versión acústica" | "version acustica" | "acústico" | "acustico" | "versão acústica"
        | "versao acustica" | "version acoustique" => "acoustic",
        _ => "",
    };
    if !base.is_empty() {
        return Some(base.to_owned());
    }
    [
        ("en vivo en ", "live in"),
        ("en directo en ", "live in"),
        ("ao vivo em ", "live in"),
        ("ao vivo no ", "live at"),
        ("ao vivo na ", "live at"),
    ]
    .into_iter()
    .find_map(|(prefix, key)| {
        let venue = label.strip_prefix(prefix)?;
        (!venue.is_empty()).then(|| format!("{key} {venue}"))
    })
}

fn has_live_venue(label: &str) -> bool {
    ["live at ", "live on ", "live in "]
        .iter()
        .any(|prefix| label.starts_with(prefix))
}

fn year_first_live_label(label: &str) -> Option<(&str, &str)> {
    let (year, performance) = label.split_once('/')?;
    let year = year.trim();
    let performance = performance.trim();
    (year.len() == 4
        && year.bytes().all(|byte| byte.is_ascii_digit())
        && has_live_venue(&crate::matching::normalize(performance)))
    .then_some((year, performance))
}

fn explicit_recording_version(label: &str) -> bool {
    let lower = label.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "live"
            | "instrumental"
            | "acoustic"
            | "karaoke"
            | "demo"
            | "cover"
            | "edit"
            | "radio edit"
            | "remix"
            | "extended"
            | "extended mix"
            | "dub"
            | "acapella"
            | "acappella"
            | "a capella"
            | "a cappella"
            | "mono"
            | "stereo"
            | "sped up"
            | "slowed"
            | "slowed + reverb"
            | "slowed - reverb"
            | "slowed and reverb"
    ) || is_video_version(label)
        || localized_version_key(&crate::matching::normalize(label)).is_some()
        || has_live_venue(&lower)
        || year_first_live_label(label).is_some()
        || ["cover by ", "cover de ", "cover of "]
            .iter()
            .any(|prefix| lower.starts_with(prefix))
        || is_release_version(&lower)
        || numbered_remix_name(&lower, '.').is_some()
        || named_remix_vocal_form(&lower)
        || [" remix", " mix", " edit", " version", " cover", " dub"]
            .iter()
            .any(|suffix| lower.ends_with(suffix))
}

/// A named remix may identify the exact vocal or dubstrumental cut.
pub fn named_remix_vocal_form(label: &str) -> bool {
    [" remix vocal", " remix dubstrumental"]
        .iter()
        .any(|suffix| {
            label
                .strip_suffix(suffix)
                .is_some_and(|name| !name.trim().is_empty())
        })
}

/// Preserve the number as part of the edition. Extract only the remixer
/// credit, accepting a decimal marker in raw or normalized title text.
pub fn numbered_remix_name(label: &str, separator: char) -> Option<&str> {
    let (name, number) = label.rsplit_once(" remix ")?;
    let number = number.strip_suffix(" extended").unwrap_or(number);
    let (major, minor) = number.split_once(separator)?;
    [major, minor]
        .iter()
        .all(|part| (1..=3).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_digit()))
        .then_some(name)
}

/// One spelling key for structured fields and parsed version annotations.
/// This never removes recording-changing words or collapses distinct years.
pub fn canonical_version_key(label: &str) -> String {
    if is_video_version(label) {
        return "video version".to_owned();
    }
    let normalized = crate::matching::normalize_version(label);
    if let Some((year, performance)) = year_first_live_label(label) {
        return format!("{} {year}", crate::matching::normalize(performance));
    }
    if let Some(key) = localized_version_key(&normalized) {
        return key;
    }
    let normalized = remaster_version_key(&normalized).unwrap_or(normalized);
    match normalized.as_str() {
        "extended" => "extended mix".to_owned(),
        "acoustic version" => "acoustic".to_owned(),
        "demo version" => "demo".to_owned(),
        "instrumental version" => "instrumental".to_owned(),
        "live version" => "live".to_owned(),
        "the solo version" => "solo version".to_owned(),
        "acapella" | "acappella" | "a capella" => "a cappella".to_owned(),
        _ => normalized,
    }
}

pub fn is_release_version(label: &str) -> bool {
    let normalized = crate::matching::normalize(label);
    remaster_version_key(&normalized).is_some() || restored_edition_year(&normalized)
}

#[derive(Debug, Clone, Copy, Default)]
pub struct VersionCategories {
    pub release: bool,
    pub performance: bool,
    pub mix: bool,
    pub cover: bool,
}
impl VersionCategories {
    pub fn known(self) -> bool {
        self.release || self.performance || self.mix || self.cover
    }
}
/// Policy categories use the same vocabulary as parsing, including labels
/// supplied as separate structured version fields. Categories never establish
/// artist, title, duration, or source identity on their own.
pub fn version_categories(label: &str) -> VersionCategories {
    let n = crate::matching::normalize(label);
    let n = localized_version_key(&n).unwrap_or(n);
    let words = n.split_whitespace().collect::<Vec<_>>();
    VersionCategories {
        release: words
            .iter()
            .any(|word| matches!(*word, "remaster" | "remastered"))
            || n.contains("restored edition")
            || remaster_version_key(&n).is_some(),
        performance: words
            .iter()
            .any(|word| matches!(*word, "live" | "acoustic" | "demo")),
        mix: words.iter().any(|word| {
            matches!(
                *word,
                "remix"
                    | "mix"
                    | "edit"
                    | "instrumental"
                    | "karaoke"
                    | "dub"
                    | "acapella"
                    | "acappella"
                    | "mono"
                    | "stereo"
            )
        }) || is_video_version(label)
            || n == "extended"
            || n.contains("a capella")
            || n.contains("a cappella")
            || n.contains("extended version")
            || n == "sped up"
            || n == "slowed"
            || n == "slowed reverb"
            || n == "slowed and reverb",
        cover: words.contains(&"cover"),
    }
}

fn restored_edition_year(label: &str) -> bool {
    let Some(year) = label.strip_prefix("restored edition ") else {
        return false;
    };
    let year = year
        .strip_prefix('\'')
        .or_else(|| year.strip_prefix('’'))
        .unwrap_or(year);
    matches!(year.len(), 2 | 4) && year.bytes().all(|byte| byte.is_ascii_digit())
}

/// Canonical comparison key for a complete, delimited mastering label.
/// Raw annotation text remains untouched; years and other version evidence are not erased.
pub fn remaster_version_key(label: &str) -> Option<String> {
    let lower = label.to_lowercase();
    let mut words: Vec<&str> = lower.split_whitespace().collect();
    if words.is_empty() || words.len() > 4 {
        return None;
    }
    let is_year = |s: &str| s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit());
    let year = if is_year(words[0]) {
        Some(words.remove(0))
    } else if words.last().is_some_and(|s| is_year(s)) {
        words.pop()
    } else {
        None
    };
    if !matches!(
        words.as_slice(),
        ["remaster"]
            | ["remastered"]
            | ["remasterizado"]
            | ["remasterizada"]
            | ["remasterisé"]
            | ["remasterisée"]
            | ["digital", "remaster"]
            | ["digital", "remastered"]
            | ["digitally", "remastered"]
    ) {
        return None;
    }
    match year {
        Some(year) => Some(format!("remastered {year}")),
        None => Some("remastered".into()),
    }
}

fn spaced_dashes(value: &str) -> impl Iterator<Item = (usize, usize)> + '_ {
    value
        .match_indices(['-', '–', '—', '−', '－'])
        .filter_map(|(start, dash)| {
            let end = start + dash.len();
            (value[..start].ends_with(char::is_whitespace)
                && value[end..].starts_with(char::is_whitespace))
            .then_some((start, end))
        })
}

fn trailing_dash_version(value: &str) -> Option<(&str, &str)> {
    let last_separator = spaced_dashes(value).last()?;
    // A recognized video-edition suffix can itself contain a presentation
    // separator ("Song - Video Version - lyrics"). Do not peel an arbitrary
    // trailing presentation word or broaden ordinary dash-title parsing.
    let video_separator = (value.len() <= 2048
        && is_lyric_presentation(&value[last_separator.1..]))
    .then(|| {
        spaced_dashes(value)
            .filter(|(_, end)| is_video_version(value[*end..].trim()))
            .last()
    })
    .flatten();
    let (separator_start, separator_end) = video_separator.unwrap_or(last_separator);
    let base = value[..separator_start].trim_end();
    let label = value[separator_end..].trim();
    if base.is_empty() {
        return None;
    }
    let normalized = crate::matching::normalize(label);
    let remix_with_vocal_version = label.split_once('/').is_some_and(|(mix, version)| {
        crate::matching::normalize(mix).ends_with(" remix")
            && crate::matching::normalize(version) == "full vocal version"
    });
    let explicit_label = label.len() <= 160
        && !label.contains(['(', ')', '[', ']', '/', '（', '）', '【', '】'])
        && !restored_edition_year(&normalized)
        && explicit_recording_version(label);
    (explicit_label
        || matches!(
            normalized.as_str(),
            "extended mix"
                | "extended version"
                | "radio edit"
                | "radio mix"
                | "radio version"
                | "vocal edit"
                | "original mix"
                | "club mix"
                | "instrumental"
                | "album version"
                | "single version"
                | "main version"
                | "acoustic"
                | "acoustic version"
                | "demo version"
                | "salsa version"
                | "bachata version"
                | "spanish version"
                | "english version"
                | "spanglish version"
                | "dub"
                | "acapella"
                | "acappella"
                | "a capella"
                | "a cappella"
                | "mono"
                | "stereo"
                | "sped up"
                | "slowed"
                | "slowed reverb"
                | "slowed and reverb"
        )
        || remix_with_vocal_version
        || is_video_version(label)
        || localized_version_key(&normalized).is_some()
        || has_live_venue(&normalized)
        || year_first_live_label(label).is_some()
        || normalized == "remix"
        || normalized.ends_with(" remix")
        || normalized.ends_with(" dub")
        || remaster_version_key(label).is_some())
    .then_some((base, label))
}

/// Split an explicit trailing feature credit from a title. The marker must be
/// anchored at the end of the recording text (apart from its guest name), so
/// A spaced dash before the marker is optional; the returned guest string
/// stays atomic. Plain "with" is intentionally not a feature marker.
fn trailing_feature_credit(value: &str) -> Option<(&str, &str)> {
    if value.len() > 2048 {
        return None;
    }
    let lower = value.to_ascii_lowercase();
    let markers = ["featuring", "feat.", "feat", "ft.", "ft", "w/"];
    let mut candidates = markers
        .iter()
        .flat_map(|marker| {
            lower
                .match_indices(marker)
                .map(move |(start, _)| (start, *marker))
        })
        .collect::<Vec<_>>();
    candidates.sort_by_key(|(start, marker)| (*start, std::cmp::Reverse(marker.len())));
    for (start, marker) in candidates {
        let before = &value[..start];
        if !before.chars().last().is_some_and(char::is_whitespace) {
            continue;
        }
        let after_start = start + marker.len();
        let after = &value[after_start..];
        if !after
            .chars()
            .next()
            .is_some_and(|c| c.is_whitespace() || matches!(c, ':' | '-' | '–' | '—'))
        {
            continue;
        }
        let credit = after
            .trim()
            .trim_start_matches(|c: char| matches!(c, ':' | '-' | '–' | '—'))
            .trim();
        if credit.is_empty() || credit.len() > 256 || credit.chars().any(char::is_control) {
            continue;
        }
        let mut base = before.trim_end();
        for separator in [" -", " –", " —"] {
            if let Some(stripped) = base.strip_suffix(separator) {
                base = stripped.trim_end();
                break;
            }
        }
        if !base.is_empty() {
            return Some((base, credit));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn normalizes_isrc_according_to_the_shared_fixture() {
        #[derive(serde::Deserialize)]
        struct Case {
            input: String,
            expected: Option<String>,
        }
        let cases: Vec<Case> = serde_json::from_str(include_str!(
            "../../../docs/fixtures/isrc-normalization.json"
        ))
        .unwrap();
        for Case { input, expected } in cases {
            assert_eq!(normalize_isrc(&input), expected, "{input:?}");
        }
    }

    #[test]
    fn upload_quality_markers_keep_presentation_labels_presentational() {
        for label in [
            "Official HD Video",
            "Official Video HD",
            "Official Music Video 4K",
            "Audio HQ",
            "HD",
            "Official Lyrics Video",
        ] {
            assert!(is_presentation_label(label), "{label}");
            let parsed = parse_recording_text(&format!("Last Nite ({label})"));
            assert_eq!(
                parsed.normalized_title_key.as_deref(),
                Some("last nite"),
                "{label}"
            );
        }
        for caption in [
            "Home (feat. Lady B) - Official Video",
            "'Home' (feat. Lady B) - Official Video",
        ] {
            let parsed = parse_recording_text(caption);
            assert_eq!(
                parsed.normalized_title_key.as_deref(),
                Some("home"),
                "{caption}"
            );
        }
        // A one-word label after a dash may be the title itself ("LSD - Audio").
        assert!(trailing_delimited_presentation("LSD - Audio").is_none());
        assert!(trailing_delimited_presentation("Burn - Lyrics").is_none());
        assert!(trailing_delimited_presentation("Home - Official Video").is_some());
        assert!(trailing_delimited_presentation("Artist | Official Video").is_none());
        assert!(trailing_delimited_presentation("Artist | Official Audio Release").is_none());
        assert!(
            trailing_delimited_presentation("Artist - Song | Official Audio Release").is_some()
        );
        // An import that wrapped the runtime twice keeps only the title.
        let parsed = parse_recording_text("The Light ((4:26))");
        assert_eq!(parsed.normalized_title_key.as_deref(), Some("the light"));
        assert_eq!(parsed.annotations[0].kind, AnnotationKind::Presentation);
        // Quality words never hide recording evidence that remains.
        for label in [
            "4K Remaster",
            "Live HD",
            "HD Remix",
            "Official HD",
            "HD Version",
        ] {
            assert!(!is_presentation_label(label), "{label}");
        }
    }
    #[test]
    fn video_editions_are_semantic_versions_across_languages() {
        for label in [
            "Video Version",
            "Versión Video",
            "Version Video",
            "Versión Videoclip",
            "versión videoclip - lyrics",
        ] {
            for title in [format!("Song ({label})"), format!("Song - {label}")] {
                let parsed = parse_recording_text(&title);
                assert_eq!(parsed.base_title, "Song", "{title}");
                assert_eq!(parsed.annotations[0].kind, AnnotationKind::SemanticVersion);
            }
            assert_eq!(canonical_version_key(label), "video version");
            assert!(version_categories(label).mix);
        }
        assert!(!is_video_version("Official Video"));
        assert!(!is_video_version("Version Video Remix"));
        assert!(!is_video_version("Version Video - Live"));
        assert!(!is_video_version("Version Video - Unknown Edition"));
        assert_ne!(
            canonical_version_key("Radio Edit"),
            canonical_version_key("Versión Video")
        );
    }

    #[test]
    fn audio_release_suffix_preserves_semantic_labels_and_other_pipe_segments() {
        let caption = "Αλίκη Βουγιουκλάκη - Ο γλάρος";
        for version in ["Live", "Cover"] {
            let raw = format!("{caption} ({version}) | Official Audio Release");
            let parsed = parse_recording_text(&raw);
            assert_eq!(parsed.title_without_recognized_annotations(), caption);
            assert_eq!(parsed.semantic_versions().collect::<Vec<_>>(), [version]);
        }

        for tail in [
            "Unclassified Release",
            "Official Audio Release Live",
            "Aliki Vougiouklaki - O glaros - Official Audio Release",
        ] {
            let raw = format!("{caption} | {tail}");
            let parsed = parse_recording_text(&raw);
            assert!(
                parsed
                    .title_without_recognized_annotations()
                    .starts_with(&format!("{caption} | ")),
                "{raw}"
            );
        }

        for raw in ["Artist | Official Video", "Artist | Official Audio Release"] {
            let parsed = parse_recording_text(raw);
            assert_eq!(parsed.base_title, raw);
            assert!(parsed.annotations.is_empty(), "{raw}");
            assert_eq!(parsed.title_without_recognized_annotations(), raw);
            assert_ne!(parsed.normalized_title_key.as_deref(), Some("artist"));
        }
    }

    #[test]
    fn spanish_official_audio_is_only_a_neutral_presentation_label() {
        let parsed = parse_recording_text("Song (Audio Oficial)");
        assert_eq!(parsed.base_title, "Song");
        assert_eq!(parsed.annotations[0].kind, AnnotationKind::Presentation);
        let live = parse_recording_text("Song (Audio Oficial) (Live)");
        assert!(live
            .annotations
            .iter()
            .any(|a| a.kind == AnnotationKind::SemanticVersion));
        assert!(!parse_recording_text("Song (Audio Oficial Remix)")
            .annotations
            .iter()
            .any(|a| a.kind == AnnotationKind::Presentation));
        assert!(parse_recording_text("Song (Audio Oficial) (Unknown Label)")
            .annotations
            .iter()
            .any(|a| a.kind == AnnotationKind::Unresolved));
    }

    #[test]
    fn reported_titles_preserve_guests_versions_and_work_names() {
        let t = parse_title("Turtledove (Epiros) [feat. Michalis Zambas]");
        assert_eq!(t.title, "Turtledove (Epiros)");
        assert_eq!(t.featured_credit.as_deref(), Some("Michalis Zambas"));
        assert_eq!(
            parse_title("Matthew (Live at Red Rocks)")
                .version
                .as_deref(),
            Some("Live at Red Rocks")
        );
        assert_eq!(
            parse_title("Marion's Theme (From \"Raiders of the Lost Ark\")").title,
            "Marion's Theme"
        );
        assert_eq!(
            parse_title("Symphony No. 5 (II. Andante)").title,
            "Symphony No. 5 (II. Andante)"
        );
        assert_eq!(
            parse_title("Ripple (Para Nana)").title,
            "Ripple (Para Nana)"
        );
        for raw in ["Diaraby (w/ Ry Cooder)", "Diaraby [w/ Ry Cooder]"] {
            let parsed = parse_title(raw);
            assert_eq!(parsed.title, "Diaraby");
            assert_eq!(parsed.featured_credit.as_deref(), Some("Ry Cooder"));
            assert!(parsed.version.is_none());
        }
        assert_eq!(parse_title("Diaraby (w/ )").title, "Diaraby (w/ )");
        for raw in ["Song (ft. Guest)", "Song [FT Guest]", "Song (Feat: Guest)"] {
            assert_eq!(parse_title(raw).featured_credit.as_deref(), Some("Guest"));
        }
        assert_eq!(
            parse_title("Marion's Theme (From ‘Raiders of the Lost Ark’)")
                .soundtrack
                .as_deref(),
            Some("Raiders of the Lost Ark")
        );
    }

    #[test]
    fn trailing_feature_markers_are_shared_credit_annotations_and_keep_the_guest_atomic() {
        for marker in ["feat.", "feat", "featuring", "ft.", "ft", "w/"] {
            for separator in [" ", " - "] {
                let text = format!("Song{separator}{marker} The Combo Bárbaro & Friends");
                let parsed = parse_title(&text);
                assert_eq!(parsed.title, "Song", "{text}");
                assert_eq!(
                    parsed.featured_credit.as_deref(),
                    Some("The Combo Bárbaro & Friends"),
                    "{text}"
                );
                let recording = parse_recording_text(&text);
                assert_eq!(recording.base_title, "Song", "{text}");
                assert_eq!(recording.annotations.len(), 1, "{text}");
                let annotation = &recording.annotations[0];
                assert_eq!(annotation.kind, AnnotationKind::FeaturedCredit, "{text}");
                assert_eq!(annotation.value, "The Combo Bárbaro & Friends", "{text}");
                assert_eq!(
                    &text[annotation.content_span.start..annotation.content_span.end],
                    "The Combo Bárbaro & Friends",
                    "{text}"
                );
            }
        }

        let compound_guest = parse_title("Song feat. Artist Featuring Friends");
        assert_eq!(compound_guest.title, "Song");
        assert_eq!(
            compound_guest.featured_credit.as_deref(),
            Some("Artist Featuring Friends")
        );

        let version = parse_recording_text("Song feat. Guest (Remix)");
        assert_eq!(version.base_title, "Song");
        assert!(version
            .annotations
            .iter()
            .any(|annotation| annotation.kind == AnnotationKind::FeaturedCredit));
        // `span` retains the original separator whitespace from base end;
        // `content_span` isolates the annotation's inner label.
        assert!(version.annotations.iter().any(|annotation| {
            annotation.kind == AnnotationKind::SemanticVersion
                && annotation.value == "Remix"
                && &"Song feat. Guest (Remix)"[annotation.span.start..annotation.span.end]
                    == " (Remix)"
                && &"Song feat. Guest (Remix)"
                    [annotation.content_span.start..annotation.content_span.end]
                    == "Remix"
        }));

        let soundtrack = parse_recording_text("Song feat. Guest (From \"Film\")");
        assert_eq!(soundtrack.base_title, "Song");
        assert!(soundtrack.annotations.iter().any(|annotation| {
            annotation.kind == AnnotationKind::Soundtrack
                && annotation.value == "From \"Film\""
                && &"Song feat. Guest (From \"Film\")"[annotation.span.start..annotation.span.end]
                    == " (From \"Film\")"
                && &"Song feat. Guest (From \"Film\")"
                    [annotation.content_span.start..annotation.content_span.end]
                    == "From \"Film\""
        }));
        assert!(soundtrack.annotations.iter().any(|annotation| {
            annotation.kind == AnnotationKind::FeaturedCredit
                && annotation.value == "Guest"
                && &"Song feat. Guest (From \"Film\")"
                    [annotation.content_span.start..annotation.content_span.end]
                    == "Guest"
        }));

        let unknown = parse_recording_text("Song feat. Guest [Unfamiliar Label]");
        assert_eq!(unknown.base_title, "Song");
        assert!(unknown
            .annotations
            .iter()
            .any(|annotation| annotation.kind == AnnotationKind::FeaturedCredit));
        assert!(unknown
            .annotations
            .iter()
            .any(|annotation| annotation.kind == AnnotationKind::Unresolved));
        assert_eq!(
            parse_title("Song feat. Guest [Unfamiliar Label]").featured_credit,
            None,
            "unrecognized trailing annotation remains opaque to parse_title"
        );

        for malformed in ["Song feat.", "Song feat. \n", "feat. Guest"] {
            assert_eq!(
                parse_title(malformed).featured_credit,
                None,
                "{malformed:?}"
            );
        }
        assert_eq!(
            parse_title("A Song Featuring Friends")
                .featured_credit
                .as_deref(),
            Some("Friends")
        );
        assert_eq!(parse_title("A Song with Friends").featured_credit, None);
        assert_eq!(
            parse_title("A Song FeaturingFriends").featured_credit,
            None,
            "a marker embedded in a word is not a feature annotation"
        );
        assert_eq!(
            parse_title("Song - Original Mix").version.as_deref(),
            Some("Original Mix")
        );
    }

    #[test]
    fn dash_named_remixes_do_not_strip_session_or_restoration_labels() {
        let parsed = parse_title("To My Love - Tainy Remix");
        assert_eq!(parsed.title, "To My Love");
        assert_eq!(parsed.version.as_deref(), Some("Tainy Remix"));
        let vocal = parse_title("Mañana Tepotzlan - Vocal Edit");
        assert_eq!(vocal.title, "Mañana Tepotzlan");
        assert_eq!(vocal.version.as_deref(), Some("Vocal Edit"));
        for title in [
            "Swing 42 - Restored Edition ’25",
            "I Got Rhythm - Rome 1949 session",
        ] {
            assert_eq!(parse_title(title).title, title);
        }
    }

    #[test]
    fn adjacent_brackets_preserve_semantic_and_guest_annotations() {
        let remix = parse_recording_text("Song[Remix]");
        assert_eq!(remix.base_title, "Song");
        assert_eq!(remix.semantic_versions().collect::<Vec<_>>(), vec!["Remix"]);
        let guest = parse_title("Song[feat. Guest]");
        assert_eq!(guest.title, "Song");
        assert_eq!(guest.featured_credit.as_deref(), Some("Guest"));
        let unknown = parse_recording_text("Song[1949 session]");
        assert_eq!(unknown.annotations[0].kind, AnnotationKind::Unresolved);
    }

    #[test]
    fn restored_edition_with_year_is_semantic_not_presentation() {
        for label in [
            "Restored Edition '25",
            "Restored Edition ’25",
            "Restored Edition 2025",
        ] {
            let parsed = parse_recording_text(&format!("Swing 42 ({label})"));
            assert_eq!(parsed.base_title, "Swing 42");
            assert_eq!(parsed.semantic_versions().collect::<Vec<_>>(), vec![label]);
        }
        for label in [
            "Restored Edition",
            "Restored Edition 2025 Session",
            "Rome 1949 session",
        ] {
            let parsed = parse_recording_text(&format!("Swing 42 ({label})"));
            assert_eq!(parsed.annotations[0].kind, AnnotationKind::Unresolved);
        }
    }

    #[test]
    fn dash_delimited_known_music_versions_are_parsed_without_rewriting_other_titles() {
        for (separator, label) in [
            (" - ", "Extended Mix"),
            (" – ", "Radio Edit"),
            (" — ", "Original Mix"),
            (" - ", "Club Mix"),
            (" - ", "Instrumental"),
            (" - ", "Single Version"),
            (" - ", "Acoustic"),
            (" - ", "Demo Version"),
            (" - ", "Radio Mix"),
            (" - ", "Radio Version"),
            (" - ", "Live"),
            (" - ", "Martin Solveig Exotic Disco Mix"),
            (" − ", "Radio Edit"),
            ("\u{a0}–\u{a0}", "Radio Edit"),
            (" - ", "1992/Live at Reading"),
        ] {
            let parsed = parse_title(&format!("Song{separator}{label}"));
            assert_eq!(parsed.title, "Song");
            assert_eq!(parsed.version.as_deref(), Some(label));
        }

        let kylie = parse_title("Can't Get You out of My Head - Extended Mix");
        assert_eq!(kylie.title, "Can't Get You out of My Head");
        assert_eq!(kylie.version.as_deref(), Some("Extended Mix"));
        let parsed = parse_recording_text("Can't Get You out of My Head - Extended Mix");
        assert_eq!(parsed.base_title, "Can't Get You out of My Head");
        assert_eq!(
            parsed.semantic_versions().collect::<Vec<_>>(),
            ["Extended Mix"]
        );
        let annotation = &parsed.annotations[0];
        assert_eq!(
            &parsed.original[annotation.content_span.start..annotation.content_span.end],
            "Extended Mix"
        );

        for raw in [
            "Love - Hate",
            "A - B - C",
            "Song - Live it Up",
            "Song - Extended Mix Part 2",
            "Song - Claptone Remix / Another Song",
            "Song - 1992/Another Song",
        ] {
            let parsed = parse_title(raw);
            assert_eq!(parsed.title, raw);
            assert!(parsed.version.is_none(), "unexpected parse for {raw}");
        }
    }
    #[test]
    fn trailing_dash_remastered_year_matches_parenthesized_semantic_version() {
        let dashed = parse_recording_text("I Will - Remastered 2009");
        let parenthesized = parse_recording_text("I Will (Remastered 2009)");
        for parsed in [&dashed, &parenthesized] {
            assert_eq!(parsed.base_title, "I Will");
            assert_eq!(
                parsed.semantic_versions().collect::<Vec<_>>(),
                ["Remastered 2009"]
            );
            assert!(!parsed.parsing_incomplete);
        }
        assert_eq!(parse_title("I Will - Remastered 2009").title, "I Will");
        assert_eq!(
            parse_title("I Will - Remastered 2009").version.as_deref(),
            Some("Remastered 2009")
        );

        let wrong_year = parse_recording_text("I Will - Remastered 2010");
        assert_eq!(wrong_year.base_title, "I Will");
        assert_eq!(
            wrong_year.semantic_versions().collect::<Vec<_>>(),
            ["Remastered 2010"]
        );
        assert_eq!(
            parse_recording_text("I Will - Live")
                .semantic_versions()
                .collect::<Vec<_>>(),
            ["Live"]
        );
        assert_eq!(
            parse_recording_text("I Will - Remix")
                .semantic_versions()
                .collect::<Vec<_>>(),
            ["Remix"]
        );
        assert_eq!(parse_recording_text("A - B - C").base_title, "A - B - C");
    }

    #[test]
    fn game_level_difficulty_is_version_only_in_level_track_context() {
        let parsed = parse_title("Level 2 - Miami (Insane)");
        assert_eq!(parsed.title, "Level 2 - Miami");
        assert_eq!(parsed.version.as_deref(), Some("Insane"));
        let parsed = parse_title("Level 2 - Miami (Insane Difficulty)");
        assert_eq!(parsed.title, "Level 2 - Miami");
        assert_eq!(parsed.version.as_deref(), Some("Insane Difficulty"));
        let catalog = parse_title("Level 2 Miami (Insane Difficulty)");
        assert_eq!(catalog.title, "Level 2 Miami");
        assert_eq!(catalog.version.as_deref(), Some("Insane Difficulty"));
        assert_eq!(
            parse_title("Level 2 Miami (Insane)").title,
            "Level 2 Miami (Insane)"
        );
        let ordinary = parse_title("Song (Insane)");
        assert_eq!(ordinary.title, "Song (Insane)");
        assert!(ordinary.version.is_none());
        let non_level = parse_title("Miami - Level 2 (Insane)");
        assert_eq!(non_level.title, "Miami - Level 2 (Insane)");
        assert!(non_level.version.is_none());
    }
    #[test]
    fn complete_album_mapping_requires_every_unique_timeline() {
        let a: Vec<_> = (0..12).map(|i| 100.0 + i as f64 * 10.0).collect();
        let mut b = a.clone();
        b.reverse();
        assert_eq!(complete_album_timeline(&a, &b).unwrap()[0], 11);
        b[0] = b[1];
        assert!(complete_album_timeline(&a, &b).is_none());
        assert!(complete_album_timeline(&a, &a[..11]).is_none());
    }
    #[test]
    fn manual_identifiers_and_legacy_raw_values_survive_hydration() {
        let mut t = Track {
            isrc: Some("USABC2600001".into()),
            provenance: json!({"manualFields":{"isrc":true},"recordingContext":{"isrc":"BRL6M0900003"}}),
            ..Default::default()
        };
        assert!(!RecordingIdentity::from_track(&t).identifier_conflict);
        hydrate_identifiers(&mut t);
        assert_eq!(t.isrc.as_deref(), Some("USABC2600001"));
        t.provenance = json!({});
        t.isrc = Some("legacy unknown".into());
        hydrate_identifiers(&mut t);
        assert_eq!(t.isrc.as_deref(), Some("legacy unknown"));
    }
    #[test]
    fn composition_identity_does_not_become_a_performer_credit() {
        let t = Track {
            provenance: json!({"recordingRelations":[{"type":"composer","artist":{"name":"John Williams"}},{"type":"performance","work":{"id":"00000000-0000-4000-8000-000000000001"}}]}),
            ..Default::default()
        };
        let i = RecordingIdentity::from_track(&t);
        assert!(!i.credits_complete);
        assert!(!i.credits_uncertain);
        assert_eq!(i.credits[0].role, "composer");
        assert_eq!(i.work_ids.len(), 1);
    }
    #[test]
    fn canonical_isrc_accepts_printed_form_and_rejects_garbage() {
        assert_eq!(
            normalize_isrc("br-l6m-09-00003").as_deref(),
            Some("BRL6M0900003")
        );
        for value in [
            "BR L6M0900003",
            "BRL6M090000",
            "BRL6M0900003extra",
            "BЯL6M0900003",
        ] {
            assert!(normalize_isrc(value).is_none());
        }
    }
    #[test]
    fn nested_ids_are_promoted_but_conflicts_and_manual_values_are_not_overwritten() {
        let mut t = Track {
            provenance: json!({"recordingContext":{"isrc":"BR-L6M-09-00003"}}),
            ..Default::default()
        };
        hydrate_identifiers(&mut t);
        assert_eq!(t.isrc.as_deref(), Some("BRL6M0900003"));
        t.provenance["remoteCatalog"] = json!({"isrc":"USABC2600001"});
        assert!(RecordingIdentity::from_track(&t).identifier_conflict);
        hydrate_identifiers(&mut t);
        assert_eq!(t.isrc.as_deref(), Some("BRL6M0900003"));
    }
    #[test]
    fn normalization_preserves_unicode_identity_and_uses_accents_only_for_search() {
        assert_eq!(
            crate::matching::normalize("Cá"),
            crate::matching::normalize("Ca\u{301}")
        );
        assert_eq!(search_fold("Cá Pra Nós"), "ca pra nos");
        assert_ne!(
            crate::matching::normalize("Cá"),
            crate::matching::normalize("Ca")
        );
    }
    #[test]
    fn recognition_links_are_explicit_and_track_specific() {
        let r = RecognitionIdentifiers::from_songrec(
            &json!({"key":"123", "isrc":"BRL6M0900003", "hub":{"options":[{"actions":[{"uri":"https://music.apple.com/fr/album/title/123?i=456"}]}]}}),
        );
        assert_eq!(r.shazam_id.as_deref(), Some("123"));
        assert!(r.apple_music_url.is_some());
        assert!(apple_music_url("https://music.apple.com.evil.test/song/123").is_none());
        assert!(apple_music_url("https://music.apple.com/album/title/123").is_none());
    }
    #[test]
    fn malformed_or_truncated_credits_are_not_complete() {
        let t = Track {
            provenance: json!({"catalog":{"artists":[{"name":"A","role":"composer"},{}],"artistCount":3}}),
            ..Default::default()
        };
        let i = RecordingIdentity::from_track(&t);
        assert!(!i.credits_complete);
        assert_eq!(i.credits[0].role, "composer");
    }

    #[test]
    fn indexed_artist_count_is_not_request_credit_completeness_without_authority() {
        let mut track = Track {
            provider: "spotify".into(),
            provider_id: "track-1".into(),
            provenance: json!({"catalog":{"provider":"spotify","verified":true,"recordingId":"track-1","artistCount":1,"artists":[{"name":"Lead"}]}}),
            ..Default::default()
        };
        assert!(!RecordingIdentity::from_track(&track).credits_complete);

        track.provenance["catalog"]["performerCreditsComplete"] = json!(true);
        assert!(RecordingIdentity::from_track(&track).credits_complete);

        // The completeness declaration is not transferable to another recording.
        track.provider_id = "track-2".into();
        assert!(!RecordingIdentity::from_track(&track).credits_complete);

        let verified_musicbrainz = Track {
            provider: "musicbrainz".into(),
            provider_id: "recording-1".into(),
            provenance: json!({"catalog":{"provider":"musicbrainz","verified":true,"recordingId":"recording-1","artistCount":1,"artists":[{"name":"Lead"}]}}),
            ..Default::default()
        };
        assert!(!RecordingIdentity::from_track(&verified_musicbrainz).credits_complete);
        let mut explicit = verified_musicbrainz;
        explicit.provenance["catalog"]["performerCreditsComplete"] = json!(true);
        assert!(RecordingIdentity::from_track(&explicit).credits_complete);
    }

    #[test]
    fn empty_credit_sources_are_absent_and_role_spellings_share_one_interpreter() {
        let track = Track {
            artist: "Lead & Guest".into(),
            provenance: json!({
                "catalog":{"artists":[],"artistCount":0},
                "remoteCatalog":{"artistRefs":[
                    {"name":"Lead","role":"Main_Artist","joinPhrase":" & "},
                    {"name":"Guest","role":"Featured-Artist","joinPhrase":""}
                ]}
            }),
            ..Default::default()
        };
        let identity = RecordingIdentity::from_track(&track);
        assert_eq!(identity.credits.len(), 2);
        assert_eq!(identity.credits[0].name, "Lead");
        assert_eq!(identity.credits[1].name, "Guest");
        assert_eq!(
            declared_credit_names(&track).unwrap(),
            vec!["Lead", "Guest"]
        );
        assert!(!identity.credits_uncertain);
        assert!(is_primary_performer_role("MAIN_ARTIST"));
        assert!(is_primary_performer_role("Primary Artist"));
        assert!(is_guest_performer_role("Featured-Artist"));
        assert!(is_non_performer_credit_role("Lyricist"));
    }

    #[test]
    fn roleless_discogs_primary_credit_has_raw_and_hydrated_identity_parity() {
        let raw = Track {
            provider: "catalog".into(),
            provider_id: "discogs:fixture".into(),
            artist: "Unknown artist".into(),
            provenance: json!({
                "catalogProvider":"discogs",
                "artistCredits":[
                    {"name":"Gillian Welch","role":"","artist":{"id":"255403","provider":"discogs"}},
                    {"name":"David Rawlings","role":"Written By","artist":{"id":"0","provider":"discogs"}}
                ]
            }),
            ..Track::default()
        };
        let hydrated_credit = &raw.provenance["artistCredits"][0];
        assert!(
            crate::legacy_discogs_credit::is_legacy_discogs_roleless_primary_credit(
                &raw,
                hydrated_credit
            )
        );
        let raw_identity = RecordingIdentity::from_track(&raw);
        let mut hydrated = raw.clone();
        hydrated.artist = "Gillian Welch".into();
        assert!(
            crate::legacy_discogs_credit::is_legacy_discogs_roleless_primary_credit(
                &hydrated,
                hydrated_credit
            )
        );
        let hydrated_identity = RecordingIdentity::from_track(&hydrated);
        assert_eq!(raw_identity.credits, hydrated_identity.credits);
        assert_eq!(raw_identity.credits[0].name, "Gillian Welch");
        assert_eq!(raw_identity.credits[0].role, "artist");
        assert!(!raw_identity.credits_uncertain);
        assert!(!hydrated_identity.credits_uncertain);
    }

    #[test]
    fn malformed_higher_priority_credit_source_blocks_lower_priority_guessing() {
        let track = Track {
            provenance: json!({
                "catalog":{"artists":"not-an-array"},
                "remoteCatalog":{"artistRefs":[{"name":"Stale fallback"}]}
            }),
            ..Default::default()
        };
        let identity = RecordingIdentity::from_track(&track);
        assert!(identity.credits.is_empty());
        assert!(!identity.credits_complete);
        assert!(identity.credits_uncertain);
        assert!(declared_credit_names(&track).is_none());
    }

    #[test]
    fn wrong_typed_roles_and_declared_credit_count_mismatch_are_uncertain() {
        let wrong_role_type = Track {
            provenance: json!({
                "artistCredits":[{"name":"Lead","role":{"unexpected":"object"}}]
            }),
            ..Default::default()
        };
        assert!(RecordingIdentity::from_track(&wrong_role_type).credits_uncertain);

        let count_mismatch = Track {
            provenance: json!({
                "catalog":{"artists":[{"name":"Lead"}],"artistCount":2}
            }),
            ..Default::default()
        };
        assert!(RecordingIdentity::from_track(&count_mismatch).credits_uncertain);

        let oversized = Track {
            provenance: json!({
                "artistCredits":(0..33).map(|i| json!({"name":format!("Artist {i}")})).collect::<Vec<_>>()
            }),
            ..Default::default()
        };
        assert!(RecordingIdentity::from_track(&oversized).credits_uncertain);

        let absent_credits = Track {
            provenance: json!({
                "catalog":{"artists":null},
                "remoteCatalog":{"artistRefs":[]},
                "artistCredits":null
            }),
            ..Default::default()
        };
        assert!(!RecordingIdentity::from_track(&absent_credits).credits_uncertain);

        for malformed in [
            json!({"artistCredits":""}),
            json!({"catalog":{"artists":{}}}),
        ] {
            let track = Track {
                provenance: malformed,
                ..Default::default()
            };
            assert!(RecordingIdentity::from_track(&track).credits_uncertain);
        }
    }
}

#[cfg(test)]
mod parsed_evidence_tests {
    use super::*;
    #[test]
    fn all_nested_annotation_spans_preserve_original_unicode_and_unknowns() {
        let original = "İ - Song (feat. Å) (Live) [432Hz] (Official Audio)";
        let parsed = parse_recording_text(original);
        assert_eq!(parsed.original, original);
        assert_eq!(parsed.base_title, "İ - Song");
        assert_eq!(
            parsed
                .annotations
                .iter()
                .map(|a| a.kind)
                .collect::<Vec<_>>(),
            vec![
                AnnotationKind::FeaturedCredit,
                AnnotationKind::SemanticVersion,
                AnnotationKind::Unresolved,
                AnnotationKind::Presentation
            ]
        );
        assert_eq!(parsed.annotations[0].value, "Å");
        for annotation in &parsed.annotations {
            assert!(original
                .get(annotation.span.start..annotation.span.end)
                .is_some());
            let content = original
                .get(annotation.content_span.start..annotation.content_span.end)
                .unwrap();
            assert!(!content.is_empty());
        }
        assert_eq!(
            &original[parsed.base_span.start..parsed.base_span.end],
            "İ - Song"
        );
    }
    #[test]
    fn parsing_is_bounded_and_does_not_invent_nonempty_keys() {
        for text in ["", "   "] {
            let parsed = parse_recording_text(text);
            assert!(parsed.normalized_title_key.is_none());
            assert!(text
                .get(parsed.base_span.start..parsed.base_span.end)
                .is_some());
        }
        for text in ["!!!", "???"] {
            assert_eq!(
                parse_recording_text(text).normalized_title_key.as_deref(),
                Some(text)
            );
        }
        let nested = format!("Song{}", " (Live)".repeat(20));
        let parsed = parse_recording_text(&nested);
        assert_eq!(parsed.annotations.len(), 16);
        assert!(parsed.parsing_incomplete);
        let huge = "İ".repeat(1100);
        let parsed = parse_recording_text(&huge);
        assert!(parsed.parsing_incomplete);
        assert!(parsed.annotations.is_empty());
        for text in [
            "İ (",
            "Å [",
            "Σ (Live",
            "🙂 ] )",
            "Song ((Live)",
            "Song [feat. Å)",
        ] {
            let parsed = parse_recording_text(text);
            for annotation in parsed.annotations {
                assert!(text
                    .get(annotation.span.start..annotation.span.end)
                    .is_some());
            }
        }
    }
}

#[cfg(test)]
mod generalized_remaster_tests {
    use super::*;
    #[test]
    fn equivalent_delimited_labels_keep_raw_text_and_year() {
        for label in [
            "Remastered 2009",
            "2009 Remastered",
            "2009 Remaster",
            "Remaster 2009",
            "2009 Digital Remaster",
            "Digitally Remastered 2009",
            "  REMASTERED   2009  ",
        ] {
            for raw in [
                format!("I Will ({label})"),
                format!("I Will [{label}]"),
                format!("I Will - {label}"),
                format!("I Will – {label}"),
                format!("I Will — {label}"),
            ] {
                let parsed = parse_recording_text(&raw);
                assert_eq!(parsed.base_title, "I Will", "{raw}");
                let versions = parsed.semantic_versions().collect::<Vec<_>>();
                assert_eq!(versions.len(), 1, "{raw}: {parsed:?}");
                assert_eq!(
                    remaster_version_key(versions[0]).as_deref(),
                    Some("remastered 2009"),
                    "{raw}"
                );
                for a in parsed.annotations {
                    assert_eq!(
                        raw[a.content_span.start..a.content_span.end].trim(),
                        label.trim()
                    );
                }
            }
        }
    }
    #[test]
    fn years_and_missing_year_stay_distinct() {
        assert_ne!(
            remaster_version_key("2009 Remaster"),
            remaster_version_key("2010 Remaster")
        );
        assert_eq!(
            remaster_version_key("Remaster").as_deref(),
            Some("remastered")
        );
        assert_eq!(
            remaster_version_key("Remastered").as_deref(),
            Some("remastered")
        );
        assert_ne!(
            remaster_version_key("Remastered"),
            remaster_version_key("Remastered 2009")
        );
        assert_eq!(
            parse_recording_text("Song (Remastered)")
                .semantic_versions()
                .collect::<Vec<_>>(),
            ["Remastered"]
        );
        assert_eq!(
            parse_recording_text("Song - Remaster")
                .semantic_versions()
                .collect::<Vec<_>>(),
            ["Remaster"]
        );
    }
    #[test]
    fn unknown_and_performance_qualifiers_are_not_erased() {
        for label in [
            "Live Remastered 2009",
            "2009 Remaster Stereo",
            "2009 Mono Remaster",
            "Remastered 2009 Remix",
            "Remastered by Bob 2009",
            "2009 2010 Remaster",
            "Remastering",
            "Remastered 09",
            "Remastered 2009-2010",
        ] {
            assert_eq!(remaster_version_key(label), None, "{label}");
        }
    }
    #[test]
    fn stacked_live_and_remaster_are_both_preserved() {
        let parsed = parse_recording_text("Song (Live) - 2009 Digital Remaster");
        assert_eq!(parsed.base_title, "Song");
        assert_eq!(
            parsed.semantic_versions().collect::<Vec<_>>(),
            ["Live", "2009 Digital Remaster"]
        );
    }
    #[test]
    fn ambiguous_bare_titles_stay_unchanged() {
        for raw in [
            "I Will Remastered 2009",
            "Remastered Love",
            "Remaster",
            "A - B - C",
        ] {
            assert_eq!(parse_recording_text(raw).base_title, raw);
        }
    }
}

#[cfg(test)]
mod catalog_title_delimiter_tests {
    use super::*;
    use crate::{
        models::Candidate,
        recording_match::{assess, MatchAction, MatchLevel, MatchStage},
    };
    use serde_json::json;

    fn title_pair(request_title: &str, catalog_title: &str) -> (Track, Candidate) {
        let request = Track {
            provider: "spotify".into(),
            provider_id: "title-fixture".into(),
            artist: "Artist".into(),
            title: request_title.into(),
            duration_seconds: Some(200.0),
            ..Track::default()
        };
        let candidate = Candidate {
            provider: "monochrome".into(),
            id: "monochrome:123".into(),
            title: catalog_title.into(),
            duration_seconds: Some(200.0),
            source_metadata: Some(json!({
                "provider": "monochrome",
                "trackId": "123",
                "catalogTitle": catalog_title,
                "artistNames": ["Artist"],
                "performerCreditsComplete": true,
                "duration": 200.0
            })),
            ..Candidate::default()
        };
        (request, candidate)
    }

    fn assess_title_pair(
        request_title: &str,
        catalog_title: &str,
        stage: MatchStage,
    ) -> MatchAction {
        let (request, candidate) = title_pair(request_title, catalog_title);
        assess(&request, &candidate, MatchLevel::Balanced, stage).action
    }

    #[test]
    fn equivalent_live_and_remaster_labels_keep_their_meaning_across_catalogs() {
        for (request, candidate) in [
            ("帰り道（Live at Wembley）", "帰り道 (Live at Wembley)"),
            ("帰り道［2009 Remaster］", "帰り道 (2009 Remaster)"),
            (
                "Hotel California - Live On MTV, 1994",
                "Hotel California (Live On MTV, 1994)",
            ),
            ("Song – Live in Paris", "Song (Live in Paris)"),
            ("Song — Live at Wembley", "Song (Live at Wembley)"),
            ("De Música Ligera (En Vivo)", "De Música Ligera (Live)"),
            ("Bongo Bong - Live", "Bongo Bong (Live Version)"),
            (
                "Madan - Martin Solveig Exotic Disco Mix",
                "Madan (Martin Solveig Exotic Disco Mix)",
            ),
            ("Song (Instrumental Version)", "Song (Instrumental)"),
            ("Diga não (Ao Vivo) [Live]", "Diga não (Live)"),
            (
                "De Música Ligera (Remasterizado 2007)",
                "De Música Ligera (2007 Remaster)",
            ),
            ("Song - 2011 Remasterizada", "Song (Remastered 2011)"),
        ] {
            assert!(
                matches!(
                    assess_title_pair(request, candidate, MatchStage::Search),
                    MatchAction::Inspect | MatchAction::Accept
                ),
                "{request} vs {candidate}"
            );
            assert_eq!(
                assess_title_pair(request, candidate, MatchStage::Resolved),
                MatchAction::Accept,
                "{request} vs {candidate}"
            );
        }
    }

    #[test]
    fn live_context_mastering_year_and_unresolved_title_text_remain_distinct() {
        for (request, candidate) in [
            ("Song（Live at Wembley）", "Song (Live at Hyde Park)"),
            ("Song - Live On MTV, 1994", "Song (Live On MTV, 1995)"),
            ("Song (Ao Vivo)", "Song (Studio Version)"),
            ("Song (Remasterizado 2007)", "Song (2008 Remaster)"),
            ("Song［Part I］", "Song (Part II)"),
            ("Song - Live it Up", "Song"),
            ("Song (En Vivo desde Buenos Aires)", "Song (Live)"),
        ] {
            assert_eq!(
                assess_title_pair(request, candidate, MatchStage::Resolved),
                MatchAction::Reject,
                "{request} vs {candidate}"
            );
        }
        assert_eq!(
            assess_title_pair("Song (Ao Vivo)", "Song", MatchStage::Resolved),
            MatchAction::Enrich
        );
        assert_ne!(
            assess_title_pair("Song - Live", "Song", MatchStage::Resolved),
            MatchAction::Accept
        );
        let parsed = parse_recording_text("帰り道（  Live at Wembley  ）");
        let annotation = &parsed.annotations[0];
        assert_eq!(
            &parsed.original[annotation.content_span.start..annotation.content_span.end],
            "Live at Wembley"
        );
        for title in ["Song（Live)", "Song[Live］", "Song （Unfinished（Live）"] {
            assert_eq!(
                parse_recording_text(title).title_without_recognized_annotations(),
                title
            );
        }
    }

    #[test]
    fn competing_soundtrack_titles_need_recording_level_proof() {
        use crate::recording_match::{Comparison, MatchReason};

        for level in [
            MatchLevel::Exact,
            MatchLevel::Balanced,
            MatchLevel::Flexible,
        ] {
            for stage in [MatchStage::Search, MatchStage::Resolved] {
                let (mut request, mut candidate) = title_pair(
                    "Song (From “Series One, Season 1”)",
                    "Song (From 'Series One, Season 2')",
                );
                let conflict = assess(&request, &candidate, level, stage);
                assert_eq!(conflict.action, MatchAction::Reject);
                assert_eq!(conflict.dimensions.work, Comparison::Conflict);
                assert!(conflict
                    .reasons
                    .contains(&MatchReason::SoundtrackWorkConflict));

                request.isrc = Some("USAAA2400001".into());
                candidate.source_metadata.as_mut().unwrap()["isrc"] = json!("USAAA2400001");
                assert!(matches!(
                    assess(&request, &candidate, level, stage).action,
                    MatchAction::Inspect | MatchAction::Accept
                ));
            }
        }
        for candidate in [
            "Song (From 'Series One, Season 1')",
            "Song (Official Audio)",
        ] {
            assert_eq!(
                assess_title_pair(
                    "Song (From “Series One, Season 1”)",
                    candidate,
                    MatchStage::Resolved
                ),
                MatchAction::Accept
            );
        }
    }
}
