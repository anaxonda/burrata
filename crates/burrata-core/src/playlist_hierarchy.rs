//! Persisted playlist folders, section definitions, and occurrence annotations.
//!
//! Ordered entry identity/order remains in SQLite's ordered playlist sidecar.
//! This preference stores user-facing hierarchy and annotations keyed by those
//! stable occurrence IDs.

use crate::portable_playlist::PlaybackRange;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const MAX_FOLDERS: usize = 2_000;
pub const MAX_PLAYLISTS: usize = 10_000;
pub const MAX_SECTIONS: usize = 256;

pub type Result<T> = std::result::Result<T, String>;

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistHierarchy {
    pub schema_version: u32,
    #[serde(default)]
    pub folders: Vec<PlaylistFolder>,
    #[serde(default)]
    pub playlists: Vec<PlaylistPlacement>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistFolder {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    pub position: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistPlacement {
    pub collection_id: String,
    #[serde(default)]
    pub folder_id: Option<String>,
    pub position: u32,
    #[serde(default)]
    pub sections: Vec<PlaylistSection>,
    #[serde(default)]
    pub occurrences: Vec<OccurrenceMetadata>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistSection {
    pub id: String,
    pub name: String,
    pub position: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OccurrenceMetadata {
    pub id: String,
    #[serde(default)]
    pub section_id: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub cue_points: Vec<f64>,
    #[serde(default)]
    pub playback_range: Option<PlaybackRange>,
}

pub fn validate(hierarchy: &PlaylistHierarchy) -> Result<()> {
    if hierarchy.schema_version != 0 && hierarchy.schema_version != 1 {
        return Err("Unsupported playlist hierarchy version".into());
    }
    if hierarchy.folders.len() > MAX_FOLDERS || hierarchy.playlists.len() > MAX_PLAYLISTS {
        return Err("Playlist hierarchy exceeds supported limits".into());
    }
    let folder_ids = hierarchy
        .folders
        .iter()
        .map(|folder| folder.id.as_str())
        .collect::<HashSet<_>>();
    if folder_ids.len() != hierarchy.folders.len() {
        return Err("Folder IDs must be unique".into());
    }
    for folder in &hierarchy.folders {
        if !is_uuid(&folder.id) || folder.name.trim().is_empty() || folder.name.len() > 512 {
            return Err("Playlist folder metadata is invalid".into());
        }
        if folder
            .parent_id
            .as_ref()
            .is_some_and(|parent| !folder_ids.contains(parent.as_str()) || parent == &folder.id)
        {
            return Err("Playlist folder parent is invalid".into());
        }
    }
    for folder in &hierarchy.folders {
        let mut cursor = folder.parent_id.as_deref();
        let mut visited = HashSet::new();
        while let Some(parent) = cursor {
            if !visited.insert(parent) || parent == folder.id {
                return Err("Playlist folder hierarchy contains a cycle".into());
            }
            cursor = hierarchy
                .folders
                .iter()
                .find(|candidate| candidate.id == parent)
                .and_then(|candidate| candidate.parent_id.as_deref());
        }
    }
    let playlist_ids = hierarchy
        .playlists
        .iter()
        .map(|playlist| playlist.collection_id.as_str())
        .collect::<HashSet<_>>();
    if playlist_ids.len() != hierarchy.playlists.len() {
        return Err("Playlist placements must be unique".into());
    }
    for playlist in &hierarchy.playlists {
        if playlist.collection_id.trim().is_empty()
            || playlist
                .folder_id
                .as_ref()
                .is_some_and(|id| !folder_ids.contains(id.as_str()))
            || playlist.sections.len() > MAX_SECTIONS
        {
            return Err("Playlist placement is invalid".into());
        }
        let section_ids = playlist
            .sections
            .iter()
            .map(|section| section.id.as_str())
            .collect::<HashSet<_>>();
        if section_ids.len() != playlist.sections.len()
            || playlist.sections.iter().any(|section| {
                !is_uuid(&section.id) || section.name.trim().is_empty() || section.name.len() > 512
            })
        {
            return Err("Playlist sections are invalid".into());
        }
        let occurrence_ids = playlist
            .occurrences
            .iter()
            .map(|occurrence| occurrence.id.as_str())
            .collect::<HashSet<_>>();
        if occurrence_ids.len() != playlist.occurrences.len()
            || playlist.occurrences.iter().any(|occurrence| {
                !is_uuid(&occurrence.id)
                    || occurrence
                        .section_id
                        .as_ref()
                        .is_some_and(|id| !section_ids.contains(id.as_str()))
            })
        {
            return Err("Playlist occurrence metadata is invalid".into());
        }
    }
    Ok(())
}

pub fn ensure_placement<'a>(
    hierarchy: &'a mut PlaylistHierarchy,
    collection_id: &str,
) -> &'a mut PlaylistPlacement {
    if let Some(index) = hierarchy
        .playlists
        .iter()
        .position(|playlist| playlist.collection_id == collection_id)
    {
        return &mut hierarchy.playlists[index];
    }
    let position = hierarchy.playlists.len() as u32;
    hierarchy.playlists.push(PlaylistPlacement {
        collection_id: collection_id.to_owned(),
        position,
        ..PlaylistPlacement::default()
    });
    hierarchy
        .playlists
        .last_mut()
        .expect("just inserted playlist placement")
}

pub fn next_position(hierarchy: &PlaylistHierarchy, folder_id: Option<&str>) -> u32 {
    hierarchy
        .playlists
        .iter()
        .filter(|playlist| playlist.folder_id.as_deref() == folder_id)
        .map(|playlist| playlist.position)
        .max()
        .unwrap_or(0)
        .saturating_add(1)
}

fn is_uuid(value: &str) -> bool {
    uuid::Uuid::parse_str(value).is_ok()
}
