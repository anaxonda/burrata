//! App compatibility exports for the core matcher.

pub(crate) use burrata_core::matching::chart_playback_identity;
pub use burrata_core::matching::{
    ephemeral_playback_identity, normalize, normalize_single_artist_name,
    normalize_title_ignoring_intraword_apostrophes, normalize_version, normalize_version_for_title,
    parse_strict_version_runtime, score_candidate, split_balanced_trailing_parenthetical,
    split_balanced_trailing_square_group, strip_trailing_display_runtime,
};
