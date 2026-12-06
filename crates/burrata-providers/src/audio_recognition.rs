//! Result of fingerprint recognition of one audio file.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AudioRecognition {
    pub provider: String,
    pub artist: String,
    pub title: String,
    pub isrc: Option<String>,
    pub shazam_id: Option<String>,
    pub excerpt_count: u8,
    /// Identifiers explicitly observed with the same value in both excerpts.
    /// Legacy records default to no agreement, regardless of excerpt_count.
    #[serde(default)]
    pub agreeing_identifiers: burrata_core::recording_identity::RecognitionIdentifiers,
}
