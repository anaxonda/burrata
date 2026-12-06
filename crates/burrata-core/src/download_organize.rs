use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadMoveRequest {
    pub asset_id: String,
    pub source_path: String,
    pub destination_path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrganizeEntry {
    pub batch_id: Uuid,
    pub root: String,
    pub request: DownloadMoveRequest,
    pub undo: bool,
    pub hash: String,
}
