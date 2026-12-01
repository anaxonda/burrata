//! Batch ownership queries and download preflight share the same recording decisions.
use crate::{models::Track, AppState, Result};
use serde::{Deserialize, Serialize};

const MAX_ITEMS: usize = 500;

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProviderRef {
    pub provider: String,
    pub id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OwnershipTrack {
    title: String,
    artists: Vec<String>,
    duration_seconds: Option<f64>,
    isrc: Option<String>,
    #[serde(default)]
    recording_mbids: Vec<String>,
    #[serde(default)]
    provider_refs: Vec<ProviderRef>,
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum OwnershipItem {
    Track {
        #[serde(flatten)]
        track: OwnershipTrack,
    },
    Album {
        release_mbid: Option<String>,
        provider_ref: Option<ProviderRef>,
        tracks: Vec<OwnershipTrack>,
    },
}

pub(crate) struct RecordingQuery {
    pub track: Track,
    pub recording_mbids: Vec<String>,
    pub provider_refs: Vec<ProviderRef>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Evidence {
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
pub(crate) enum Decision {
    Owned {
        evidence: Evidence,
        local_asset_id: String,
        copies: usize,
    },
    NotOwned,
    Ambiguous,
}

#[derive(Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum OwnershipResult {
    Track {
        #[serde(flatten)]
        decision: Decision,
    },
    Album {
        owned_count: usize,
        total: usize,
        tracks: Vec<Decision>,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DownloadSkip {
    item_index: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    track_index: Option<usize>,
    evidence: Evidence,
    local_asset_id: String,
}

fn valid_ref(reference: &ProviderRef) -> bool {
    !reference.provider.trim().is_empty()
        && reference.provider.len() <= 64
        && !reference.id.trim().is_empty()
        && reference.id.len() <= 1024
}

impl OwnershipTrack {
    fn into_query(self) -> Result<RecordingQuery> {
        if self.title.len() > 4096
            || self.artists.len() > 32
            || self.artists.iter().any(|artist| artist.len() > 1024)
            || self
                .duration_seconds
                .is_some_and(|d| !d.is_finite() || d <= 0.)
            || self.isrc.as_ref().is_some_and(|isrc| isrc.len() > 32)
            || self.recording_mbids.len() > 16
            || !self
                .recording_mbids
                .iter()
                .all(|id| crate::spotify_mb_crosswalk::valid_mbid(id))
            || self.provider_refs.len() > 16
            || !self.provider_refs.iter().all(valid_ref)
        {
            return Err("Invalid ownership track metadata".into());
        }
        let reference = self.provider_refs.first();
        let track = Track {
            title: self.title,
            artist: self.artists.join(" & "),
            duration_seconds: self.duration_seconds,
            isrc: self
                .isrc
                .as_deref()
                .and_then(crate::recording_identity::normalize_isrc),
            provider: reference.map_or_else(String::new, |reference| reference.provider.clone()),
            provider_id: reference.map_or_else(String::new, |reference| reference.id.clone()),
            ..Track::default()
        };
        Ok(RecordingQuery {
            track,
            recording_mbids: self
                .recording_mbids
                .into_iter()
                .map(|id| id.to_ascii_lowercase())
                .collect(),
            provider_refs: self.provider_refs,
        })
    }
}

async fn resolve(
    state: tauri::State<'_, AppState>,
    items: Vec<OwnershipItem>,
) -> Result<Vec<OwnershipResult>> {
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        if items.len() > MAX_ITEMS {
            return Err("Ownership accepts at most 500 items and 500 tracks".into());
        }
        let mut queries = Vec::new();
        let mut album_sizes = Vec::with_capacity(items.len());
        for item in items {
            match item {
                OwnershipItem::Track { track } => {
                    if queries.len() == MAX_ITEMS {
                        return Err("Ownership accepts at most 500 items and 500 tracks".into());
                    }
                    queries.push(track.into_query()?);
                    album_sizes.push(None);
                }
                OwnershipItem::Album {
                    release_mbid,
                    provider_ref,
                    tracks,
                } => {
                    if !release_mbid
                        .as_deref()
                        .is_some_and(crate::spotify_mb_crosswalk::valid_mbid)
                        && !provider_ref.as_ref().is_some_and(valid_ref)
                    {
                        return Err(
                            "Ownership albums require a release MBID or provider reference".into(),
                        );
                    }
                    if tracks.len() > MAX_ITEMS - queries.len() {
                        return Err("Ownership accepts at most 500 items and 500 tracks".into());
                    }
                    album_sizes.push(Some(tracks.len()));
                    for track in tracks {
                        queries.push(track.into_query()?);
                    }
                }
            }
        }
        let mut decisions = store.ownership_decisions(&queries)?.into_iter();
        album_sizes
            .into_iter()
            .map(|size| {
                if let Some(total) = size {
                    let tracks: Vec<_> = decisions.by_ref().take(total).collect();
                    let owned_count = tracks
                        .iter()
                        .filter(|decision| matches!(decision, Decision::Owned { .. }))
                        .count();
                    Ok(OwnershipResult::Album {
                        owned_count,
                        total,
                        tracks,
                    })
                } else {
                    decisions
                        .next()
                        .map(|decision| OwnershipResult::Track { decision })
                        .ok_or_else(|| "Missing ownership decision".to_string())
                }
            })
            .collect()
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub(crate) async fn local_ownership(
    state: tauri::State<'_, AppState>,
    items: Vec<OwnershipItem>,
) -> Result<Vec<OwnershipResult>> {
    resolve(state, items).await
}

#[tauri::command]
pub(crate) async fn filter_owned_for_download(
    state: tauri::State<'_, AppState>,
    items: Vec<OwnershipItem>,
) -> Result<Vec<DownloadSkip>> {
    let mut skipped = Vec::new();
    for (item_index, result) in resolve(state, items).await?.into_iter().enumerate() {
        let mut add_skip = |decision, track_index| {
            if let Decision::Owned {
                evidence,
                local_asset_id,
                ..
            } = decision
            {
                skipped.push(DownloadSkip {
                    item_index,
                    track_index,
                    evidence,
                    local_asset_id,
                });
            }
        };
        match result {
            OwnershipResult::Track { decision } => add_skip(decision, None),
            OwnershipResult::Album { tracks, .. } => {
                for (track_index, decision) in tracks.into_iter().enumerate() {
                    add_skip(decision, Some(track_index));
                }
            }
        }
    }
    Ok(skipped)
}
