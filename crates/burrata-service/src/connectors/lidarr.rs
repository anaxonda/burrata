//! Minimal Lidarr v1 API client (API key in `X-Api-Key`, never echoed).
use super::{clean_base_url, describe_error, describe_status, http_client, ImportMode};
use serde::Serialize;
use serde_json::{json, Value};
use std::path::PathBuf;

const SERVICE: &str = "Lidarr";

#[derive(Clone)]
pub struct LidarrClient {
    http: reqwest::Client,
    base: String,
    key: String,
}

/// Where an album stands in Lidarr.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AlbumStanding {
    pub in_lidarr: bool,
    pub monitored: bool,
    /// Monitored and not fully present on disk.
    pub wanted: bool,
    pub album_id: Option<u64>,
    /// The album's MusicBrainz release group id (Lidarr's `foreignAlbumId`).
    pub release_group_id: Option<String>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub track_count: u64,
    pub track_file_count: u64,
}

impl LidarrClient {
    pub fn new(base_url: &str, api_key: &str) -> Result<Self, String> {
        if api_key.is_empty() {
            return Err("Enter a Lidarr API key".into());
        }
        Ok(Self {
            http: http_client()?,
            base: clean_base_url(SERVICE, base_url)?,
            key: api_key.to_owned(),
        })
    }

    async fn send(&self, request: reqwest::RequestBuilder) -> Result<Value, String> {
        let response = request
            .header("X-Api-Key", &self.key)
            .send()
            .await
            .map_err(|e| describe_error(SERVICE, &e))?;
        let status = response.status();
        if !status.is_success() {
            return Err(describe_status(SERVICE, status));
        }
        response
            .json()
            .await
            .map_err(|_| "Lidarr returned an invalid response".to_string())
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    pub async fn system_status(&self) -> Result<Value, String> {
        self.send(self.http.get(self.url("/api/v1/system/status")))
            .await
    }

    pub async fn root_folders(&self) -> Result<Value, String> {
        self.send(self.http.get(self.url("/api/v1/rootfolder")))
            .await
    }

    /// Whether Lidarr can see the folder `remote`: it appears in a listing of
    /// its parent (Lidarr's filesystem browser).
    pub async fn can_see_folder(&self, remote: &str) -> Result<bool, String> {
        let trimmed = remote.trim_end_matches('/');
        if trimmed.is_empty() {
            return Ok(true);
        }
        let parent = match trimmed.rsplit_once('/') {
            Some(("", _)) | None => "/",
            Some((parent, _)) => parent,
        };
        let listing = self
            .send(
                self.http
                    .get(self.url("/api/v1/filesystem"))
                    .query(&[("path", parent), ("includeFiles", "false")]),
            )
            .await?;
        Ok(listing["directories"].as_array().is_some_and(|dirs| {
            dirs.iter().any(|dir| {
                dir["path"]
                    .as_str()
                    .is_some_and(|path| path.trim_end_matches('/') == trimmed)
            })
        }))
    }

    /// Queue `DownloadedAlbumsScan` for `path`; returns the command id.
    pub async fn scan_downloaded_album(&self, path: &str, mode: ImportMode) -> Result<u64, String> {
        let body = json!({
            "name": "DownloadedAlbumsScan",
            "path": path,
            "importMode": mode.lidarr_value(),
        });
        let value = self
            .send(self.http.post(self.url("/api/v1/command")).json(&body))
            .await?;
        value
            .get("id")
            .and_then(Value::as_u64)
            .ok_or_else(|| "Lidarr did not return a command id".to_string())
    }

    /// Lidarr's interactive-import view of a folder: one item per audio file
    /// with the artist, album and tracks it recognized and any rejections.
    pub async fn manual_import_items(&self, folder: &str) -> Result<Vec<Value>, String> {
        let value = self
            .send(
                self.http
                    .get(self.url("/api/v1/manualimport"))
                    .query(&[("folder", folder), ("filterExistingFiles", "false")]),
            )
            .await?;
        value
            .as_array()
            .cloned()
            .ok_or_else(|| "Lidarr returned an invalid import listing".to_string())
    }

    /// Queue Lidarr's interactive `ManualImport` for every recognized file in
    /// `folder` (what its Interactive Import screen does after the user
    /// accepts "has missing tracks"). Returns the command id.
    pub async fn manual_import(&self, folder: &str, mode: ImportMode) -> Result<u64, String> {
        let items = self.manual_import_items(folder).await?;
        let files: Vec<Value> = items.iter().filter_map(manual_import_file).collect();
        if files.is_empty() {
            return Err("Lidarr recognized none of the files".into());
        }
        let body =
            json!({"name": "ManualImport", "files": files, "importMode": mode.lidarr_value()});
        let value = self
            .send(self.http.post(self.url("/api/v1/command")).json(&body))
            .await?;
        value
            .get("id")
            .and_then(Value::as_u64)
            .ok_or_else(|| "Lidarr did not return a command id".to_string())
    }

    /// `(status, message)` of a command; status is Lidarr's own word
    /// (queued, started, completed, failed, aborted, cancelled).
    pub async fn command(&self, id: u64) -> Result<(String, Option<String>), String> {
        let value = self
            .send(self.http.get(self.url(&format!("/api/v1/command/{id}"))))
            .await?;
        let status = value
            .get("status")
            .and_then(Value::as_str)
            .ok_or("Lidarr returned an invalid command status")?
            .to_ascii_lowercase();
        let message = value
            .get("message")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty())
            .map(str::to_owned);
        Ok((status, message))
    }

    fn standing(album: &Value) -> AlbumStanding {
        let id = album.get("id").and_then(Value::as_u64).filter(|id| *id > 0);
        let stats = &album["statistics"];
        let track_count = stats["totalTrackCount"].as_u64().unwrap_or(0);
        let track_file_count = stats["trackFileCount"].as_u64().unwrap_or(0);
        let monitored = id.is_some() && album["monitored"].as_bool().unwrap_or(false);
        AlbumStanding {
            in_lidarr: id.is_some(),
            monitored,
            wanted: monitored && track_file_count < track_count.max(1),
            album_id: id,
            release_group_id: album["foreignAlbumId"].as_str().map(str::to_owned),
            title: album["title"].as_str().map(str::to_owned),
            artist: album["artist"]["artistName"].as_str().map(str::to_owned),
            track_count,
            track_file_count,
        }
    }

    /// Look an album up by MusicBrainz release group id.
    pub async fn album_by_release_group(&self, id: &str) -> Result<AlbumStanding, String> {
        let list = self
            .send(
                self.http
                    .get(self.url("/api/v1/album"))
                    .query(&[("foreignAlbumId", id)]),
            )
            .await?;
        Ok(list
            .as_array()
            .and_then(|items| items.first())
            .map(Self::standing)
            .unwrap_or(AlbumStanding {
                in_lidarr: false,
                monitored: false,
                wanted: false,
                album_id: None,
                release_group_id: None,
                title: None,
                artist: None,
                track_count: 0,
                track_file_count: 0,
            }))
    }

    /// Free-text lookup; items Lidarr already holds carry a positive id.
    pub async fn album_lookup(&self, term: &str) -> Result<Vec<AlbumStanding>, String> {
        let list = self
            .send(
                self.http
                    .get(self.url("/api/v1/album/lookup"))
                    .query(&[("term", term)]),
            )
            .await?;
        Ok(list
            .as_array()
            .map(|items| items.iter().take(10).map(Self::standing).collect())
            .unwrap_or_default())
    }

    /// The raw lookup items for a search term (the shape `POST /album` takes back).
    pub async fn album_lookup_raw(&self, term: &str) -> Result<Vec<Value>, String> {
        let list = self
            .send(
                self.http
                    .get(self.url("/api/v1/album/lookup"))
                    .query(&[("term", term)]),
            )
            .await?;
        Ok(list.as_array().cloned().unwrap_or_default())
    }

    async fn profile_id(&self, root: &Value, key: &str, list: &str) -> Result<u64, String> {
        if let Some(id) = root[key].as_u64().filter(|id| *id > 0) {
            return Ok(id);
        }
        let profiles = self.send(self.http.get(self.url(list))).await?;
        profiles
            .as_array()
            .and_then(|all| all.first())
            .and_then(|p| p["id"].as_u64())
            .ok_or_else(|| "Lidarr has no profile to add the album with".to_string())
    }

    /// Add an album Lidarr does not hold yet, monitored, with its artist added
    /// unmonitored (so no other album of the artist is wanted) and no search for
    /// a release started: the files are already on hand. `item` is a lookup item.
    pub async fn add_album(&self, item: &Value) -> Result<(), String> {
        let roots = self.root_folders().await?;
        let root = roots
            .as_array()
            .and_then(|all| all.iter().find(|r| r["accessible"] != false))
            .ok_or("Lidarr has no accessible root folder to add the album to")?;
        let path = root["path"]
            .as_str()
            .ok_or("Lidarr root folder has no path")?;
        let quality = self
            .profile_id(root, "defaultQualityProfileId", "/api/v1/qualityprofile")
            .await?;
        let metadata = self
            .profile_id(root, "defaultMetadataProfileId", "/api/v1/metadataprofile")
            .await?;
        let mut album = item.clone();
        let mut artist = item["artist"].clone();
        if !artist.is_object() {
            return Err("Lidarr's lookup gave no artist for the album".into());
        }
        artist["qualityProfileId"] = json!(quality);
        artist["metadataProfileId"] = json!(metadata);
        artist["rootFolderPath"] = json!(path);
        artist["monitored"] = json!(true);
        artist["addOptions"] = json!({"monitor": "none", "searchForMissingAlbums": false});
        album["artist"] = artist;
        album["monitored"] = json!(true);
        album["addOptions"] = json!({"searchForNewAlbum": false});
        self.send(self.http.post(self.url("/api/v1/album")).json(&album))
            .await?;
        Ok(())
    }

    /// Paths of the files Lidarr holds for a release group (after an import).
    pub async fn imported_paths(&self, release_group_id: &str) -> Result<Vec<PathBuf>, String> {
        let list = self
            .send(
                self.http
                    .get(self.url("/api/v1/album"))
                    .query(&[("foreignAlbumId", release_group_id)]),
            )
            .await?;
        let Some(id) = list
            .as_array()
            .and_then(|items| items.first())
            .and_then(|album| album["id"].as_u64())
        else {
            return Ok(Vec::new());
        };
        let files = self
            .send(
                self.http
                    .get(self.url("/api/v1/trackfile"))
                    .query(&[("albumId", id.to_string())]),
            )
            .await?;
        Ok(files
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|f| f["path"].as_str())
                    .map(PathBuf::from)
                    .collect()
            })
            .unwrap_or_default())
    }
}

/// One `ManualImport` file entry from an interactive-import item, when Lidarr
/// recognized its artist, album and tracks.
fn manual_import_file(item: &Value) -> Option<Value> {
    let id = |v: &Value| v.as_u64().filter(|n| *n > 0);
    let tracks: Vec<u64> = item["tracks"]
        .as_array()?
        .iter()
        .filter_map(|t| id(&t["id"]))
        .collect();
    if tracks.is_empty() {
        return None;
    }
    Some(json!({
        "path": item["path"].as_str()?,
        "artistId": id(&item["artist"]["id"])?,
        "albumId": id(&item["album"]["id"])?,
        "albumReleaseId": id(&item["albumReleaseId"])?,
        "trackIds": tracks,
        "quality": item["quality"],
        "indexerFlags": item["indexerFlags"].as_u64().unwrap_or(0),
        "disableReleaseSwitching": false,
    }))
}

/// How many files Lidarr recognized when the only thing against importing the
/// folder is that the album is incomplete (every file identified, every
/// rejection about missing tracks). `None` when anything else is wrong.
pub fn only_missing_tracks(items: &[Value]) -> Option<usize> {
    if items.is_empty() || items.iter().any(|i| manual_import_file(i).is_none()) {
        return None;
    }
    let incomplete = |reason: &str| {
        let r = reason.to_lowercase();
        r.contains("missing tracks") || r.contains("not close enough")
    };
    let mut rejected = false;
    for item in items {
        for rejection in item["rejections"].as_array().into_iter().flatten() {
            rejected = true;
            if !incomplete(rejection["reason"].as_str().unwrap_or_default()) {
                return None;
            }
        }
    }
    rejected.then_some(items.len())
}

#[cfg(test)]
mod manual_import_tests {
    use super::*;

    fn item(rejections: &[&str]) -> Value {
        json!({
            "path": "/media/downloads/x/01.mp3",
            "artist": {"id": 3}, "album": {"id": 1}, "albumReleaseId": 9,
            "tracks": [{"id": 77}], "quality": {"quality": {"id": 2}},
            "rejections": rejections.iter().map(|r| json!({"reason": r, "type": "permanent"})).collect::<Vec<_>>(),
        })
    }

    #[test]
    fn a_folder_rejected_only_for_missing_tracks_can_be_imported_by_choice() {
        let ok = [
            item(&[
                "Album match is not close enough: 52.6 % vs 80 % [tracks, missing tracks]",
                "Has missing tracks",
            ]),
            item(&["Has missing tracks"]),
        ];
        assert_eq!(only_missing_tracks(&ok), Some(2));
        // Any other reason, an unrecognized file, or nothing to import: no offer.
        assert_eq!(
            only_missing_tracks(&[item(&["Has missing tracks"]), item(&["Not an upgrade"])]),
            None
        );
        assert_eq!(
            only_missing_tracks(&[json!({"path": "/x.mp3", "tracks": [], "rejections": []})]),
            None
        );
        assert_eq!(only_missing_tracks(&[]), None);
        assert_eq!(
            only_missing_tracks(&[item(&[])]),
            None,
            "nothing rejected: the scan would have worked"
        );
    }

    #[test]
    fn manual_import_sends_the_ids_lidarr_recognized() {
        let file = manual_import_file(&item(&["Has missing tracks"])).unwrap();
        assert_eq!(file["artistId"], 3);
        assert_eq!(file["albumId"], 1);
        assert_eq!(file["albumReleaseId"], 9);
        assert_eq!(file["trackIds"], json!([77]));
        assert!(manual_import_file(
            &json!({"path": "/x", "tracks": [{"id": 1}], "artist": {"id": 0}})
        )
        .is_none());
    }
}
