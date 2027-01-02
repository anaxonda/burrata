//! Reviewable collection imports (preview, apply, retry, enrich), shared by the desktop app,
//! the headless daemon and the Android app, and by the browser companion bridge.
use burrata_core::{
    browser_import::{BrowserEntry, BrowserImportResult, BrowserSnapshot},
    models::{Chart, Track},
};
use burrata_store::storage::Store;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet};

pub use burrata_core::chart_changes::changes;

pub fn previous(store: &Store, source: &str) -> Result<Option<Chart>, String> {
    store
        .latest_browser_import(source)?
        .map(|i| store.load_browser_import(&i.id))
        .transpose()
}

pub fn preview(store: &Store, snapshot: BrowserSnapshot) -> Result<Value, String> {
    let chart = burrata_providers::browser_snapshot::validate_snapshot(&snapshot)?;
    let previous = previous(store, &chart.source_url)?;
    let id = uuid::Uuid::new_v4().to_string();
    let complete = burrata_core::browser_import::snapshot_complete(&snapshot);
    let delta = changes(previous.as_ref(), &chart, complete);
    store.set_provider_cache(
        "collection-import-preview.v1",
        &id,
        &json!({"snapshot":snapshot,"baseId":previous.as_ref().map(|c|&c.id)}),
        900,
    )?;
    let mut preview = json!({"previewId":id,"title":chart.title,"sourceUrl":chart.source_url,"capturedCount":snapshot.entries.len(),"uniqueRecordings":chart.tracks.len(),"expectedTotal":snapshot.expected_total,"complete":complete,"changes":delta,"failedSources":snapshot.failed_sources,"albumUrls":snapshot.album_urls,"warnings":burrata_core::browser_import::snapshot_warnings(&snapshot,&chart),"sample":chart.tracks.iter().take(20).map(|t|json!({"title":t.title,"artist":t.artist,"version":t.version})).collect::<Vec<_>>()});
    if snapshot.provider == "bandcamp" && snapshot.kind == "playlist" {
        preview["playlistTracks"] = Value::Array(
            snapshot
                .entries
                .iter()
                .map(|entry| json!({"position":entry.position,"artist":entry.artist,"title":entry.title,"version":entry.version}))
                .collect(),
        );
    }
    Ok(preview)
}

pub fn apply(store: &Store, preview_id: &str) -> Result<BrowserImportResult, String> {
    let _library_write = store.try_library_write()?;
    apply_inner(store, preview_id)
}

fn apply_inner(store: &Store, preview_id: &str) -> Result<BrowserImportResult, String> {
    uuid::Uuid::parse_str(preview_id).map_err(|_| "Invalid import preview ID")?;
    if let Some(result) = store.browser_import_by_id(preview_id)? {
        return Ok(result);
    }
    let cached = store
        .get_provider_cache("collection-import-preview.v1", preview_id)?
        .ok_or("Import preview expired; prepare a new preview")?;
    let snapshot: BrowserSnapshot =
        serde_json::from_value(cached["snapshot"].clone()).map_err(|_| "Invalid import preview")?;
    let current = previous(store, &snapshot.source_url)?;
    if current.as_ref().map(|c| c.id.as_str()) != cached["baseId"].as_str() {
        return Err("The source changed after this preview; prepare a fresh preview".into());
    }
    let mut chart = burrata_providers::browser_snapshot::validate_snapshot(&snapshot)?;
    chart.id = preview_id.to_owned();
    store.import_browser_chart_reviewed(&chart, &snapshot, Some(cached["baseId"].as_str()))
}

/// What the browser companion does with the library. The app calls the store in its own process;
/// a window with a separate player asks the player, whose window tools run the same functions.
pub trait CompanionLibrary: Send + Sync {
    fn preview(&self, snapshot: BrowserSnapshot) -> Result<Value, String>;
    fn apply(&self, preview_id: &str) -> Result<BrowserImportResult, String>;
    fn import_snapshot(&self, snapshot: &BrowserSnapshot) -> Result<BrowserImportResult, String>;
    /// The playlists a track can be added to.
    fn target_playlists(&self) -> Result<Value, String>;
    fn append_track(&self, collection_id: &str, track: &Track) -> Result<Value, String>;
}

impl CompanionLibrary for Store {
    fn preview(&self, snapshot: BrowserSnapshot) -> Result<Value, String> {
        preview(self, snapshot)
    }
    fn apply(&self, preview_id: &str) -> Result<BrowserImportResult, String> {
        apply(self, preview_id)
    }
    fn import_snapshot(&self, snapshot: &BrowserSnapshot) -> Result<BrowserImportResult, String> {
        import_snapshot(self, snapshot)
    }
    fn target_playlists(&self) -> Result<Value, String> {
        target_playlists(self)
    }
    fn append_track(&self, collection_id: &str, track: &Track) -> Result<Value, String> {
        append_track(self, collection_id, track)
    }
}

/// Import what the companion captured, without a review step.
pub fn import_snapshot(
    store: &Store,
    snapshot: &BrowserSnapshot,
) -> Result<BrowserImportResult, String> {
    let chart = burrata_providers::browser_snapshot::validate_snapshot(snapshot)?;
    store
        .import_browser_chart(&chart, snapshot)
        .map_err(|error| error.to_string())
}

pub fn target_playlists(store: &Store) -> Result<Value, String> {
    let playlists: Vec<_> = store
        .list_collections()?
        .into_iter()
        .filter(|collection| collection.id != burrata_store::storage::DOWNLOADS_COLLECTION_ID)
        .collect();
    serde_json::to_value(playlists).map_err(|error| error.to_string())
}

/// Add one captured track to a playlist, making an editable copy of a synced one first.
pub fn append_track(store: &Store, collection_id: &str, track: &Track) -> Result<Value, String> {
    let _library_write = store.try_library_write()?;
    let target = burrata_engine::playlist_sync::ensure_editable_collection(store, collection_id)?;
    store.add_to_collection(&target, std::slice::from_ref(track))?;
    burrata_providers::playlist_preferences::resync_favorite_flags_after_collection_change(
        store, &target,
    )?;
    let name = store
        .list_collections()
        .ok()
        .and_then(|all| all.into_iter().find(|item| item.id == target))
        .map(|collection| collection.name)
        .unwrap_or_else(|| "playlist".into());
    Ok(json!({"collectionId": target, "collectionName": name,
        "trackTitle": track.title, "artist": track.artist}))
}

/// Apply an import preview and optionally append its reviewed tracks to a chosen playlist.
pub fn apply_with_destination(
    store: &Store,
    preview_id: &str,
    destination_collection_id: Option<&str>,
    duplicate_policy: Option<&str>,
    folder_path: Option<&str>,
    section_name: Option<&str>,
) -> Result<BrowserImportResult, String> {
    let Some(destination_id) = destination_collection_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return apply(store, preview_id);
    };
    let _library_write = store.try_library_write()?;
    let policy = duplicate_policy.unwrap_or("keep");
    if !matches!(policy, "keep" | "skip") {
        return Err("Choose keep or skip for duplicate handling".into());
    }
    let binding = json!({"destinationCollectionId":destination_id,"duplicatePolicy":policy,"folderPath":folder_path.unwrap_or(""),"sectionName":section_name.unwrap_or("")});
    if let Some(previous) =
        store.get_provider_cache("collection-import-destination.v1", preview_id)?
    {
        if previous != binding {
            return Err("This preview was already applied with a different destination".into());
        }
        return apply_inner(store, preview_id);
    }
    let target = burrata_engine::playlist_sync::ensure_editable_collection(store, destination_id)?;
    let previous_count = store
        .list_collections()?
        .into_iter()
        .find(|collection| collection.id == target)
        .map(|collection| collection.track_count)
        .unwrap_or(0);
    let result = apply_inner(store, preview_id)?;
    let imported = store.load_browser_import(&result.id)?;
    if policy == "skip" {
        store.add_to_collection(&target, &imported.tracks)?;
    } else {
        store.append_playlist_entries(&target, &imported.tracks)?;
    }
    let after_count = store
        .list_collections()?
        .into_iter()
        .find(|collection| collection.id == target)
        .map(|collection| collection.track_count)
        .unwrap_or(previous_count);
    if folder_path.is_some_and(|value| !value.trim().is_empty())
        || section_name.is_some_and(|value| !value.trim().is_empty())
    {
        burrata_engine::playlist_hierarchy::place_imported_items(
            store,
            &target,
            folder_path.unwrap_or(""),
            section_name.unwrap_or(""),
            if policy == "skip" {
                after_count.saturating_sub(previous_count) as usize
            } else {
                imported.tracks.len()
            },
        )?;
    }
    store.set_provider_cache(
        "collection-import-destination.v1",
        preview_id,
        &binding,
        900,
    )?;
    Ok(result)
}

pub async fn retry(store: &Store, import_id: &str) -> Result<Value, String> {
    let saved = store
        .browser_import_by_id(import_id)?
        .ok_or("Saved import not found")?;
    if saved.provider != "bandcamp" || saved.failed_sources.is_empty() {
        return Err("This import has no failed album pages to retry".into());
    }
    let mut snapshot = burrata_providers::collection_sources::import_bandcamp_album_collection(
        &saved.source_url,
        &saved.title,
        saved.failed_sources.clone(),
    )
    .await?;
    let old = store.load_browser_import(import_id)?;
    let entry_key = |e: &BrowserEntry| {
        (
            e.provider_id.clone(),
            e.source_url.clone(),
            e.title.clone(),
            e.metadata["albumUrl"].as_str().map(str::to_owned),
            e.metadata["trackNumber"].as_u64(),
        )
    };
    let mut seen: HashSet<_> = snapshot.entries.iter().map(&entry_key).collect();
    for track in old.tracks {
        for value in track.provenance["rawCaptures"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let entry: BrowserEntry =
                serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
            if seen.insert(entry_key(&entry)) {
                snapshot.entries.push(entry);
            }
        }
    }
    snapshot.album_urls = saved.album_urls.clone();
    for entry in &mut snapshot.entries {
        if let Some(index) = saved
            .album_urls
            .iter()
            .position(|url| entry.metadata["albumUrl"].as_str() == Some(url.as_str()))
        {
            entry.metadata["albumOrder"] = json!(index + 1);
        }
    }
    snapshot.entries.sort_by_key(|e| {
        (
            e.metadata["albumOrder"].as_u64().unwrap_or(u64::MAX),
            e.metadata["trackNumber"]
                .as_u64()
                .unwrap_or(e.position as u64),
        )
    });
    for (i, entry) in snapshot.entries.iter_mut().enumerate() {
        entry.position = i as u32 + 1;
    }
    // Retrying failures does not prove the full Discover page is captured.
    snapshot.complete = false;
    preview(store, snapshot)
}

pub async fn enrich(store: &Store, track_id: &str) -> Result<Value, String> {
    let track = store.get_track(track_id)?.ok_or("Saved track not found")?;
    let raw = track.provenance["importMetadata"]["albumUrl"]
        .as_str()
        .unwrap_or(&track.source_url);
    let details = if url::Url::parse(raw).is_ok_and(|page| page.path().starts_with("/album/")) {
        let snapshot = burrata_providers::collection_sources::import_bandcamp(raw).await?;
        let entry = snapshot
            .entries
            .iter()
            .find(|e| e.source_url.as_deref() == Some(track.source_url.as_str()))
            .or_else(|| {
                snapshot
                    .entries
                    .iter()
                    .find(|e| e.title == track.title && e.artist == track.artist)
            })
            .ok_or("Saved track was not present on its album page")?;
        json!({"artworkUrl":entry.artwork_url,"album":entry.album,"releaseDate":entry.release_date,"metadata":entry.metadata})
    } else {
        let (_sender, cancel) = tokio::sync::watch::channel(false);
        burrata_providers::bandcamp::resolve_track_page_audio(
            raw,
            cancel,
            tokio::time::Instant::now() + std::time::Duration::from_secs(12),
        )
        .await?
        .page_metadata
    };
    let updated = burrata_providers::import_metadata::fill_bandcamp(store, &track, &details, raw)?;
    Ok(
        json!({"trackId":updated.id,"artworkUrl":updated.artwork_url,"album":updated.album,"metadata":updated.provenance["importMetadata"]}),
    )
}

fn beatport_browser_artist_credits(
    track: &burrata_core::models::Track,
) -> Option<Vec<burrata_core::browser_import::BrowserArtistCredit>> {
    let artists = track.provenance["raw"]["artists"].as_array()?;
    if artists.is_empty() || artists.len() > 32 {
        return None;
    }
    let mut credits = Vec::with_capacity(artists.len());
    for (index, row) in artists.iter().enumerate() {
        let identity = row.get("artist").unwrap_or(row);
        let name = row["name"]
            .as_str()
            .or(identity["name"].as_str())
            .or(identity["artist_name"].as_str())?
            .trim();
        if name.is_empty() || name.len() > 512 || name.chars().any(char::is_control) {
            return None;
        }
        let role = row["role"]["name"]
            .as_str()
            .or(row["role"].as_str())
            .filter(|value| !value.trim().is_empty())
            .unwrap_or("artist");
        let provider_id = row["id"]
            .as_str()
            .or(identity["id"].as_str())
            .map(str::to_owned);
        credits.push(burrata_core::browser_import::BrowserArtistCredit {
            name: name.to_owned(),
            role: Some(role.to_owned()),
            provider_id,
            join_phrase: Some(if index + 1 < artists.len() {
                ", ".to_owned()
            } else {
                String::new()
            }),
            provenance: Some("beatportCatalogArtistRow".into()),
        });
    }
    Some(credits)
}

pub async fn read_collection_snapshot(
    url: &str,
    connections: &burrata_providers::connections::ConnectionManager,
) -> Result<BrowserSnapshot, String> {
    let provider = burrata_providers::browser_snapshot::provider_from_url(&url)?;
    let snapshot = if matches!(provider, "beatport" | "traxsource") {
        let source = burrata_providers::providers::provider(provider)?
            .get_chart(&url)
            .await?;
        let entries = source
            .tracks
            .into_iter()
            .enumerate()
            .map(|(index, t)| BrowserEntry {
                metadata: serde_json::json!({"remixers":t.remixers.clone().map(serde_json::to_value).and_then(std::result::Result::ok).unwrap_or_else(||t.provenance["remixers"].clone())}),
                artist_credits: beatport_browser_artist_credits(&t),
                provider_id: Some(t.provider_id),
                source_url: Some(t.source_url),
                artist: t.artist,
                title: t.title,
                version: t.version,
                position: (index + 1) as u32,
                rank: t.rank,
                duration_seconds: t.duration_seconds,
                bpm: t.bpm,
                key: t.key,
                album: t.album,
                label: t.label,
                genre: t.genre,
                release_date: t.release_date,
                artwork_url: t.artwork_url,
                isrc: t.isrc,
                catalog_number: t.catalog_number,
            })
            .collect::<Vec<_>>();
        let top100 = url.ends_with("/top-100") || url.ends_with("/top");
        BrowserSnapshot {
            failed_sources: vec![],
            album_urls: vec![],
            schema_version: 1,
            provider: provider.into(),
            kind: "chart".into(),
            title: source.title,
            raw_page_title: None,
            source_url: source.source_url,
            captured_at: chrono::Utc::now().to_rfc3339(),
            complete: top100 && entries.len() == 100,
            expected_total: top100.then_some(100),
            warnings: if top100 {
                vec![]
            } else {
                vec![
                    "Direct page capture has no verified total; retained as a partial import."
                        .into(),
                ]
            },
            entries,
        }
    } else {
        burrata_providers::collection_sources::import_source(&url, connections).await?
    };
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn partial_capture_never_proposes_removals() {
        let chart = |ids: &[&str]| Chart {
            id: String::new(),
            provider: "test".into(),
            title: "test".into(),
            source_url: String::new(),
            fetched_at: String::new(),
            tracks: ids
                .iter()
                .map(|id| burrata_core::models::Track {
                    id: (*id).into(),
                    ..Default::default()
                })
                .collect(),
            stale: false,
            warning: None,
        };
        let old = chart(&["a", "b"]);
        let next = chart(&["b", "c"]);
        assert_eq!(changes(Some(&old), &next, false)["removed"], 0);
        assert_eq!(
            changes(Some(&old), &next, false)["retainedFromEarlierCapture"],
            1
        );
        assert_eq!(changes(Some(&old), &next, true)["removed"], 1);
    }

    fn snapshot(title: &str) -> BrowserSnapshot {
        serde_json::from_value(json!({"schemaVersion":1,"provider":"spotify","kind":"playlist","title":"Test","sourceUrl":"https://open.spotify.com/playlist/0123456789ABCDEFGHIJKL","capturedAt":"2026-10-24T12:00:00Z","complete":true,"expectedTotal":1,"warnings":[],"entries":[{"providerId":"0123456789ABCDEFGHIJKL","sourceUrl":"https://open.spotify.com/track/0123456789ABCDEFGHIJKL","artist":"Artist","title":title,"position":1}]})).unwrap()
    }

    #[test]
    fn bandcamp_playlist_preview_exposes_all_occurrences_without_importing() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            burrata_providers::test_support::open_store(&directory.path().join("imports.sqlite"))
                .unwrap();
        let mut playlist = snapshot("Repeated song");
        playlist.provider = "bandcamp".into();
        playlist.source_url = "https://bandcamp.com/listener/playlist/mix".into();
        playlist.entries[0].source_url = Some("https://artist.bandcamp.com/track/repeated".into());
        playlist.entries = (1..=25)
            .map(|position| {
                let mut entry = playlist.entries[0].clone();
                entry.position = position;
                entry
            })
            .collect();
        playlist.expected_total = Some(25);

        let preview = preview(&store, playlist).unwrap();
        assert_eq!(preview["capturedCount"], 25);
        assert_eq!(preview["uniqueRecordings"], 1);
        assert_eq!(preview["playlistTracks"].as_array().unwrap().len(), 25);
        assert_eq!(preview["playlistTracks"][24]["position"], 25);
        assert_eq!(preview["playlistTracks"][24]["title"], "Repeated song");
        assert!(store.list_browser_imports().unwrap().is_empty());
    }
    #[test]
    fn reviewed_import_is_idempotent_and_rejects_a_stale_base() {
        let directory = tempfile::tempdir().unwrap();
        let store =
            burrata_providers::test_support::open_store(&directory.path().join("imports.sqlite"))
                .unwrap();
        let first = preview(&store, snapshot("First")).unwrap();
        assert!(store.list_browser_imports().unwrap().is_empty());
        let id = first["previewId"].as_str().unwrap();
        let applied = apply(&store, id).unwrap();
        assert_eq!(apply(&store, id).unwrap().id, applied.id);
        assert_eq!(store.list_browser_imports().unwrap().len(), 1);
        let pending = preview(&store, snapshot("Pending")).unwrap();
        let intervening = snapshot("New capture");
        let chart = burrata_providers::browser_snapshot::validate_snapshot(&intervening).unwrap();
        store.import_browser_chart(&chart, &intervening).unwrap();
        assert!(apply(&store, pending["previewId"].as_str().unwrap())
            .unwrap_err()
            .contains("changed"));
    }
}

/// Service-layer view of the import operations (automation tools).
pub struct ServiceHost;
impl crate::CollectionImportHost for ServiceHost {
    fn preview_url<'a>(
        &'a self,
        store: &'a Store,
        connections: &'a burrata_providers::connections::ConnectionManager,
        url: &'a str,
        album_urls: Option<Vec<String>>,
    ) -> crate::BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            let snapshot = if let Some(urls) = album_urls {
                burrata_providers::collection_sources::import_bandcamp_album_collection(
                    url,
                    "Bandcamp Discover",
                    urls,
                )
                .await?
            } else {
                read_collection_snapshot(url, connections).await?
            };
            preview(store, snapshot)
        })
    }
    fn preview_snapshot(&self, store: &Store, raw: Value) -> Result<Value, crate::CommandError> {
        let snapshot = serde_json::from_value(raw)
            .map_err(|e| crate::CommandError::invalid_argument(e.to_string()))?;
        preview(store, snapshot).map_err(crate::CommandError::failed)
    }
    fn apply(&self, store: &Store, preview_id: &str) -> Result<Value, String> {
        let result = apply(store, preview_id)?;
        serde_json::to_value(result).map_err(|e| e.to_string())
    }
    fn apply_with_destination(
        &self,
        store: &Store,
        preview_id: &str,
        destination_collection_id: Option<&str>,
        duplicate_policy: Option<&str>,
        folder_path: Option<&str>,
        section_name: Option<&str>,
    ) -> Result<Value, String> {
        let result = apply_with_destination(
            store,
            preview_id,
            destination_collection_id,
            duplicate_policy,
            folder_path,
            section_name,
        )?;
        serde_json::to_value(result).map_err(|e| e.to_string())
    }
    fn retry<'a>(
        &'a self,
        store: &'a Store,
        import_id: &'a str,
    ) -> crate::BoxFuture<'a, Result<Value, String>> {
        Box::pin(retry(store, import_id))
    }
    fn enrich<'a>(
        &'a self,
        store: &'a Store,
        track_id: &'a str,
    ) -> crate::BoxFuture<'a, Result<Value, String>> {
        Box::pin(enrich(store, track_id))
    }
}
