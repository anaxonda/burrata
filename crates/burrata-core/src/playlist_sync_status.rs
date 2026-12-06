use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistSyncStatus {
    pub scanned: usize,
    pub synchronized: usize,
    #[serde(default)]
    pub migrated_generated_imports: usize,
    #[serde(default)]
    pub repaired_track_metadata: usize,
    pub warnings: Vec<String>,
    pub mirrors_directory: Option<String>,
    pub sources: Vec<PlaylistSourceStatus>,
    #[serde(default)]
    pub paused_mirrors: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistSourceStatus {
    pub path: String,
    pub name: String,
    pub entry_count: usize,
    pub state: String,
    pub warning: Option<String>,
    pub collection_id: Option<String>,
    pub revision: Option<String>,
}
