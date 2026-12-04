//! App compatibility exports for the core matcher.

pub(crate) use burrata_core::recording_identity::{
    artist_search_fold, canonical_version_key, catalog_lookup_isrc, declared_credit_names,
    is_guest_performer_role, is_non_performer_credit_role, is_performer_credit_role,
    is_presentation_label, is_primary_performer_role, is_release_version, named_remix_vocal_form,
    normalize_credit_role, numbered_remix_name, remaster_version_key, title_search_fold,
    trusted_musicbrainz_ordinals, version_categories, VerifiedArtistCreditSetVariant,
    VersionCategories, PARSER_VERSION,
};
pub use burrata_core::recording_identity::{
    complete_album_timeline, hydrate_identifiers, normalize_isrc, parse_recording_text,
    parse_title, placeholder_title, same_isrc, search_fold, AnnotationKind, AnnotationObservation,
    DurationObservation, EvidenceAuthority, EvidenceOrigin, IdentifierObservation,
    ParsedRecordingText, ParsedRecordingTitle, PerformerObservation, PreparedRecordingEvidence,
    RecognitionIdentifiers, RecordingCredit, RecordingIdentity, TextAnnotation, TextObservation,
    TextSpan,
};
