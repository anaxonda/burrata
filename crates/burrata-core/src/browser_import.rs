//! Browser capture snapshot and import-result types plus their pure helpers.

use crate::models::{Chart, Track};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserSnapshot {
    pub schema_version: u32,
    pub provider: String,
    pub kind: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_page_title: Option<String>,
    pub source_url: String,
    pub captured_at: String,
    pub complete: bool,
    pub expected_total: Option<usize>,
    #[serde(default)]
    pub warnings: Vec<String>,
    pub entries: Vec<BrowserEntry>,
    #[serde(default)]
    pub failed_sources: Vec<String>,
    #[serde(default)]
    pub album_urls: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserEntry {
    pub provider_id: Option<String>,
    pub source_url: Option<String>,
    pub artist: String,
    pub title: String,
    pub version: Option<String>,
    pub position: u32,
    pub rank: Option<u32>,
    pub duration_seconds: Option<f64>,
    pub bpm: Option<f64>,
    pub key: Option<String>,
    pub album: Option<String>,
    pub label: Option<String>,
    pub genre: Option<String>,
    pub release_date: Option<String>,
    pub artwork_url: Option<String>,
    pub isrc: Option<String>,
    pub catalog_number: Option<String>,
    /// Optional, explicitly rendered artist links. This field is absent from
    /// older extension snapshots and is never treated as a complete credit set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist_credits: Option<Vec<BrowserArtistCredit>>,
    #[serde(default)]
    pub metadata: Value,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserArtistCredit {
    pub name: String,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub join_phrase: Option<String>,
    #[serde(default)]
    pub provenance: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserImportResult {
    pub id: String,
    pub provider: String,
    pub kind: String,
    pub title: String,
    pub source_url: String,
    pub fetched_at: String,
    pub collection_id: String,
    pub captured_count: usize,
    pub imported_count: usize,
    pub expected_total: Option<usize>,
    pub complete: bool,
    pub warnings: Vec<String>,
    #[serde(default)]
    pub failed_sources: Vec<String>,
    #[serde(default)]
    pub album_urls: Vec<String>,
    #[serde(default)]
    pub changes: Value,
}
pub fn snapshot_warnings(s: &BrowserSnapshot, chart: &Chart) -> Vec<String> {
    let mut warnings = s.warnings.clone();
    if s.entries.len() != chart.tracks.len() {
        warnings.push(
            "Duplicate entries retain their first position; all occurrence positions are preserved"
                .into(),
        );
    }
    if s.expected_total.is_some_and(|n| n != s.entries.len()) {
        warnings
            .push("Captured count differs from the expected total; capture is incomplete".into());
    }
    if s.complete && s.expected_total.is_none() {
        warnings.push("Completion cannot be verified without a known total".into());
    } else if s.complete && !snapshot_complete(s) && s.expected_total == Some(s.entries.len()) {
        warnings.push("Captured positions have gaps; capture is incomplete".into());
    }
    warnings
}
pub fn snapshot_complete(s: &BrowserSnapshot) -> bool {
    let positions: HashSet<_> = s.entries.iter().map(|e| e.position).collect();
    s.complete
        && s.expected_total == Some(s.entries.len())
        && positions.len() == s.entries.len()
        && (1..=s.entries.len() as u32).all(|p| positions.contains(&p))
}
/// Expand deduplicated browser playlist/album tracks into their captured ordered occurrences.
/// Chart snapshots intentionally remain unique by recording identity so rank and chart storage
/// semantics are unchanged.
pub fn expand_playlist_occurrences(tracks: Vec<Track>) -> Vec<Track> {
    let mut expanded = Vec::new();
    let mut ordinal = 0usize;
    for track in tracks {
        let kind = track.provenance.get("sourceKind").and_then(Value::as_str);
        let position_field = match kind {
            Some("playlist" | "collection") => Some("playlistPosition"),
            Some("album") => Some("albumPosition"),
            _ => None,
        };
        let Some(position_field) = position_field else {
            expanded.push((track, ordinal, None));
            ordinal += 1;
            continue;
        };
        let positions = track
            .provenance
            .get("occurrencePositions")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_u64).collect::<Vec<_>>())
            .filter(|items| !items.is_empty())
            .unwrap_or_else(|| {
                track
                    .provenance
                    .get(position_field)
                    .and_then(Value::as_u64)
                    .into_iter()
                    .collect()
            });
        for position in positions {
            let mut occurrence = track.clone();
            occurrence.provenance["position"] = json!(position);
            occurrence.provenance[position_field] = json!(position);
            expanded.push((occurrence, ordinal, Some(position)));
            ordinal += 1;
        }
    }
    expanded.sort_by_key(|(_, ordinal, position)| (position.unwrap_or(u64::MAX), *ordinal));
    expanded.into_iter().map(|(track, _, _)| track).collect()
}
