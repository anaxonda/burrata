use serde::{Deserialize, Serialize};

pub const RELOCATE_MOVE_LOG_KEY: &str = "libraryFiles.lastRelocateBatch";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelocateMoveEntry {
    pub asset_id: String,
    pub recording_id: String,
    pub old_path: String,
    pub new_path: String,
    pub expected_size_bytes: u64,
    pub expected_hash: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelocateMoveLog {
    pub batch_id: String,
    pub old_root: String,
    pub new_root: String,
    pub created_at: String,
    pub moves: Vec<RelocateMoveEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UndoRelocateAssetsResult {
    pub batch_id: String,
    pub old_root: String,
    pub new_root: String,
    pub restored_count: usize,
    pub restored_paths: Vec<String>,
}

#[cfg(any(windows, test))]
pub fn windows_asset_path_key(path: &str) -> String {
    let path = path.replace('/', "\\").to_lowercase();
    if let Some(unc) = path.strip_prefix(r"\\?\unc\") {
        return format!(r"\\{unc}");
    }
    if let Some(disk) = path.strip_prefix(r"\\?\") {
        if disk.as_bytes().get(1..3) == Some(b":\\") {
            return disk.to_owned();
        }
    }
    path
}

pub fn asset_path_key(path: &str) -> std::borrow::Cow<'_, str> {
    #[cfg(windows)]
    return windows_asset_path_key(path).into();
    #[cfg(not(windows))]
    return path.into();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f2_windows_path_keys_treat_verbatim_and_user_paths_as_one_claim() {
        assert_eq!(
            windows_asset_path_key(r"\\?\C:\Music\Claimed.flac"),
            windows_asset_path_key("c:/music/claimed.flac")
        );
        assert_eq!(
            windows_asset_path_key(r"\\?\UNC\Server\Share\Music\Claimed.flac"),
            windows_asset_path_key(r"\\server\share\music\claimed.flac")
        );
        assert_ne!(
            windows_asset_path_key(r"\\?\Volume{one}\Music\Claimed.flac"),
            windows_asset_path_key(r"\\?\Volume{two}\Music\Claimed.flac")
        );
    }
}
