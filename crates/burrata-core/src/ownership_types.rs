use crate::models::Track;
use serde::{Deserialize, Serialize};

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderRef {
    pub provider: String,
    pub id: String,
}

pub struct RecordingQuery {
    pub track: Track,
    pub recording_mbids: Vec<String>,
    pub provider_refs: Vec<ProviderRef>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Evidence {
    Isrc,
    Mbid,
    VerifiedAlias,
    ExactPolicy,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(
    tag = "status",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Decision {
    Owned {
        evidence: Evidence,
        local_asset_id: String,
        copies: usize,
    },
    NotOwned,
    Ambiguous,
}
