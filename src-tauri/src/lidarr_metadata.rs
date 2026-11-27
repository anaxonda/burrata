//! Bounded access to Lidarr's MusicBrainz-derived metadata service.
use serde_json::Value;
use std::time::Duration;

const BASE: &str = "https://api.lidarr.audio/api/v0.4/";
const MAX_BODY: usize = 2 * 1024 * 1024;

pub(crate) async fn get(
    client: &reqwest::Client,
    path: &str,
    query: &[(&str, String)],
) -> Result<Value, String> {
    let mut url = reqwest::Url::parse(BASE)
        .map_err(|_| "Invalid metadata endpoint")?
        .join(path)
        .map_err(|_| "Invalid metadata path")?;
    for (key, value) in query {
        url.query_pairs_mut().append_pair(key, value);
    }
    tokio::time::timeout(Duration::from_millis(1500), async {
        crate::diagnostic_metrics::record_http_send_attempt();
        let mut response = client
            .get(url)
            .send()
            .await
            .map_err(|_| "Lidarr unavailable")?;
        if !response.status().is_success() {
            return Err("Lidarr unavailable".to_owned());
        }
        if response
            .content_length()
            .is_some_and(|n| n > MAX_BODY as u64)
        {
            return Err("Lidarr response too large".to_owned());
        }
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "Lidarr response unavailable")?
        {
            if chunk.len() > MAX_BODY.saturating_sub(body.len()) {
                return Err("Lidarr response too large".to_owned());
            }
            body.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&body).map_err(|_| "Invalid Lidarr response".to_owned())
    })
    .await
    .map_err(|_| "Lidarr timed out".to_owned())?
}

/// Convert only fields with an equivalent MusicBrainz meaning. Never trim identity text.
pub(crate) fn artist(value: &Value) -> Option<Value> {
    let id = value["id"].as_str()?;
    if !crate::spotify_mb_crosswalk::valid_mbid(id) {
        return None;
    }
    let name = value["artistname"].as_str()?;
    if name.trim().is_empty() || name.len() > 1024 {
        return None;
    }
    let mut relations = Vec::new();
    for link in value["links"].as_array()? {
        if let (Some(target), Some(kind)) = (link["target"].as_str(), link["type"].as_str()) {
            if target.len() <= 2048 && kind.len() <= 128 {
                relations.push(serde_json::json!({"type":kind,"url":{"resource":target}}));
            }
        }
    }
    Some(
        serde_json::json!({"id":id,"name":name,"sort-name":value["sortname"],"disambiguation":value["disambiguation"],"type":value["type"],"relations":relations}),
    )
}

/// The release-group ID is distinct from every contained release edition ID.
pub(crate) fn album(value: &Value) -> Option<Value> {
    let id = value["id"].as_str()?;
    let title = value["title"].as_str()?;
    if !crate::spotify_mb_crosswalk::valid_mbid(id) || title.trim().is_empty() || title.len() > 1024
    {
        return None;
    }
    let artists = value["artists"].as_array()?;
    // Lidarr does not expose complete credited join phrases; defer joint credits.
    if artists.len() != 1 {
        return None;
    }
    let artist = artist(&artists[0])?;
    if value["artistid"].as_str()? != artist["id"].as_str()? {
        return None;
    }
    Some(
        serde_json::json!({"id":id,"title":title,"first-release-date":value["releasedate"],"primary-type":value["type"],"artist-credit":[{"name":artist["name"],"artist":{"id":artist["id"],"name":artist["name"]}}]}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refuses_invalid_and_oversize_identity_and_joint_credits() {
        let a = serde_json::json!({"id":"00000000-0000-4000-8000-000000000001","artistname":"Artist","links":[]});
        assert!(artist(&a).is_some());
        let mut invalid = a.clone();
        invalid["id"] = "bad/id".into();
        assert!(artist(&invalid).is_none());
        invalid = a.clone();
        invalid["artistname"] = "x".repeat(1025).into();
        assert!(artist(&invalid).is_none());
        let album = serde_json::json!({"id":"00000000-0000-4000-8000-000000000002","title":"Album","artistid":a["id"],"artists":[a.clone(),a]});
        assert!(super::album(&album).is_none());
    }
}
