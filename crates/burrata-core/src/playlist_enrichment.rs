//! Fields a playlist enrichment lookup may contribute.

use serde::Serialize;
use serde_json::Value;

/// Fields a lookup may contribute. Empty values contribute nothing.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnrichmentFields {
    pub duration_seconds: Option<f64>,
    pub isrc: Option<String>,
    pub album: Option<String>,
    /// `provenance.artistCredits` rows; only written when they render the
    /// saved artist text exactly.
    pub artist_credits: Vec<Value>,
}
