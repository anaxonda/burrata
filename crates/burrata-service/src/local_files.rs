//! Files on this computer, as the desktop app and the window's tools see them.
use burrata_core::models::LocalAsset;
use burrata_store::storage::Store;

/// A registered file and whether it is still there.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackInfoFile {
    #[serde(flatten)]
    pub asset: LocalAsset,
    pub presence: &'static str,
}

pub fn track_info_file(asset: LocalAsset) -> TrackInfoFile {
    let presence = match std::fs::metadata(&asset.path) {
        Ok(metadata) if metadata.is_file() => "present",
        Ok(_) => "missing",
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => "missing",
        Err(_) => "unverified",
    };
    TrackInfoFile { asset, presence }
}

/// The newest registration of each of these paths, with its presence.
pub fn asset_presence_for_paths(
    store: &Store,
    paths: &[String],
) -> Result<Vec<TrackInfoFile>, String> {
    let mut seen = std::collections::HashSet::new();
    // The Store accepts at most 200 paths and returns newest registrations first.
    store.list_assets_for_paths(paths).map(|files| {
        files
            .into_iter()
            .filter(|asset| seen.insert(asset.path.clone()))
            .map(track_info_file)
            .collect()
    })
}
