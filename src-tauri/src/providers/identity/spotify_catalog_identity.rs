//! App compatibility exports for the core matcher.

#[cfg(test)]
#[path = "../../../../crates/burrata-core/src/spotify_catalog_identity_test_fixtures.rs"]
pub(crate) mod test_fixtures;

pub(crate) use burrata_core::spotify_catalog_identity::{
    name_matches_caption_prefix, numbered_movement_album_request,
    numbered_movement_caption_matches, spotify_artist_credit_fingerprint, valid_spotify_id,
    SpotifyArtistCreditFingerprint, SpotifyArtistCreditRef,
};
