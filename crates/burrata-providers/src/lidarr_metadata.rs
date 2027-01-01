//! Bounded access to Lidarr's MusicBrainz-derived metadata service.
use serde_json::Value;
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

pub(crate) const BASE: &str = "https://api.lidarr.audio/api/v0.4/";
const MAX_BODY: usize = 2 * 1024 * 1024;
const REQUEST_BUDGET: Duration = Duration::from_millis(1500);
static REQUEST_SLOTS: Semaphore = Semaphore::const_new(4);

pub async fn get(
    client: &reqwest::Client,
    path: &str,
    query: &[(&str, String)],
) -> Result<Value, String> {
    get_at(client, BASE, path, query).await
}

pub async fn get_at(
    client: &reqwest::Client,
    base: &str,
    path: &str,
    query: &[(&str, String)],
) -> Result<Value, String> {
    let mut url = reqwest::Url::parse(base)
        .map_err(|_| "Invalid metadata endpoint")?
        .join(path)
        .map_err(|_| "Invalid metadata path")?;
    for (key, value) in query {
        url.query_pairs_mut().append_pair(key, value);
    }
    #[cfg(test)]
    crate::test_support::assert_loopback(&url);
    let started = Instant::now();
    let result = tokio::time::timeout(REQUEST_BUDGET, async {
        let _slot = REQUEST_SLOTS
            .acquire()
            .await
            .map_err(|_| "Lidarr unavailable")?;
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
    .map_err(|_| "Lidarr timed out".to_owned())
    .and_then(|result| result);
    if std::env::var_os("BURRATA_PERF_TRACE").is_some() {
        eprintln!(
            "[perf] lidarr.request elapsed_ms={} ok={}",
            started.elapsed().as_millis(),
            result.is_ok()
        );
    }
    result
}

/// Convert only fields with an equivalent MusicBrainz meaning. Never trim identity text.
pub fn artist(value: &Value) -> Option<Value> {
    let id = value["id"].as_str()?;
    if !burrata_store::spotify_mb_crosswalk::valid_mbid(id) {
        return None;
    }
    let name = value["artistname"].as_str()?;
    if name.trim().is_empty() || name.len() > 1024 {
        return None;
    }
    let relations = relations(value["links"].as_array()?);
    Some(
        serde_json::json!({"id":id,"name":name,"sort-name":value["sortname"],"disambiguation":value["disambiguation"],"type":value["type"],"relations":relations}),
    )
}

fn relations(links: &[Value]) -> Vec<Value> {
    links
        .iter()
        .filter_map(|link| {
            let target = link["target"].as_str()?;
            let kind = link["type"].as_str()?;
            (target.len() <= 2048 && kind.len() <= 128)
                .then(|| serde_json::json!({"type":kind,"url":{"resource":target}}))
        })
        .collect()
}

fn release_cover(value: &Value, group: &str) -> Option<String> {
    value["images"].as_array()?.iter().find_map(|image| {
        if !image["CoverType"].as_str()?.eq_ignore_ascii_case("cover") {
            return None;
        }
        let mut url = reqwest::Url::parse(image["remoteUrl"].as_str()?).ok()?;
        if url.scheme() != "https"
            || url.host_str() != Some("coverartarchive.org")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return None;
        }
        let mut parts = url.path_segments()?;
        let entity = parts.next()?;
        let id = parts.next()?;
        let file = parts.next()?;
        if parts.next().is_some() || file.is_empty() {
            return None;
        }
        let verified = match entity {
            "release-group" if id == group => true,
            "release"
                if burrata_store::spotify_mb_crosswalk::valid_mbid(id)
                    && value["Releases"]
                        .as_array()?
                        .iter()
                        .any(|row| row["Id"].as_str() == Some(id)) =>
            {
                true
            }
            _ => false,
        };
        if !verified {
            return None;
        }
        let stem = file.strip_suffix(".jpg")?;
        let image_id = stem.split('-').next()?;
        if image_id.is_empty() || !image_id.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let thumbnail = format!("/{entity}/{id}/{image_id}-250.jpg");
        url.set_path(&thumbnail);
        Some(url.to_string())
    })
}

/// The release-group ID is distinct from every contained release edition ID.
pub fn album(value: &Value) -> Option<Value> {
    let id = value["id"].as_str()?;
    let title = value["title"].as_str()?;
    if !burrata_store::spotify_mb_crosswalk::valid_mbid(id)
        || title.trim().is_empty()
        || title.len() > 1024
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
        serde_json::json!({"id":id,"title":title,"first-release-date":value["releasedate"],"primary-type":value["type"],"artist-credit":[{"name":artist["name"],"artist":{"id":artist["id"],"name":artist["name"]}}],
            "relations":value["links"].as_array().map(|links| relations(links)).unwrap_or_default(),
            "lidarr-cover":release_cover(value, id)}),
    )
}

/// Normalize a complete Lidarr release-group response for representative edition
/// selection. Identity reads still take edition details from MusicBrainz, which
/// supplies fields absent here such as recording relations and ISRCs.
pub fn release_group(value: &Value, expected_id: &str) -> Option<Value> {
    if !burrata_store::spotify_mb_crosswalk::valid_mbid(expected_id)
        || value["id"].as_str()? != expected_id
    {
        return None;
    }
    // Album normalization rejects ambiguous joint credits.
    let group = album(value)?;
    let artist_id = value["artistid"].as_str()?;
    let releases = value["Releases"].as_array()?;
    if releases.is_empty() || releases.len() > 10_000 {
        return None;
    }
    let mut seen = std::collections::HashSet::new();
    let mut normalized = Vec::with_capacity(releases.len());
    for release in releases {
        let id = release["Id"].as_str()?;
        if !burrata_store::spotify_mb_crosswalk::valid_mbid(id)
            || id == expected_id
            || !seen.insert(id)
        {
            return None;
        }
        let status = release["Status"].as_str()?;
        if status.is_empty() {
            return None;
        }
        let date = release["ReleaseDate"].as_str()?;
        if date.is_empty() {
            return None;
        }
        let count = usize::try_from(release["TrackCount"].as_u64()?).ok()?;
        let tracks = release["Tracks"].as_array()?;
        if count == 0 || count != tracks.len() || count > 10_000 {
            return None;
        }
        let media = release["Media"].as_array()?;
        if media.is_empty() {
            return None;
        }
        let mut positions = std::collections::HashSet::new();
        let media_positions = media
            .iter()
            .map(|m| m["Position"].as_u64().filter(|n| *n > 0))
            .collect::<Option<std::collections::HashSet<_>>>()?;
        if media_positions.len() != media.len() {
            return None;
        }
        for track in tracks {
            let medium = track["MediumNumber"]
                .as_u64()
                .filter(|n| media_positions.contains(n))?;
            let position = track["TrackPosition"].as_u64().filter(|n| *n > 0)?;
            let title = track["TrackName"].as_str()?;
            if title.trim().is_empty()
                || title.len() > 1024
                || track["ArtistId"].as_str()? != artist_id
                || !track["Id"]
                    .as_str()
                    .is_some_and(burrata_store::spotify_mb_crosswalk::valid_mbid)
                || !track["RecordingId"]
                    .as_str()
                    .is_some_and(burrata_store::spotify_mb_crosswalk::valid_mbid)
                || !positions.insert((medium, position))
            {
                return None;
            }
        }
        normalized.push(serde_json::json!({"id": id, "status": status, "date": date}));
    }
    Some(serde_json::json!({"id": group["id"], "releases": normalized}))
}

const VARIOUS_ARTISTS: &str = "89ad4ac3-39f7-470e-963a-56509c546377";

/// One edition of a release group in the shape of a MusicBrainz release. The
/// copy has no ISRCs, recording relations or per-track credits.
pub fn edition(value: &Value, group: &str, edition: &str) -> Option<Value> {
    // Checks every edition for one album artist and a complete track list.
    release_group(value, group)?;
    let artist = artist(&value["artists"][0])?;
    if artist["id"].as_str()? == VARIOUS_ARTISTS {
        return None;
    }
    let release = value["Releases"]
        .as_array()?
        .iter()
        .find(|release| release["Id"].as_str() == Some(edition))?;
    let media = release["Media"]
        .as_array()?
        .iter()
        .map(|medium| {
            let position = medium["Position"].as_u64()?;
            let tracks: Vec<_> = release["Tracks"]
                .as_array()?
                .iter()
                .filter(|track| track["MediumNumber"].as_u64() == Some(position))
                .map(|track| {
                    let length = track["DurationMs"].as_u64().filter(|length| *length > 0);
                    serde_json::json!({
                        "id": track["Id"], "number": track["TrackNumber"],
                        "position": track["TrackPosition"], "title": track["TrackName"],
                        "recording": {"id": track["RecordingId"], "length": length},
                    })
                })
                .collect();
            Some(serde_json::json!({
                "position": position, "format": medium["Format"],
                "track-count": tracks.len(), "tracks": tracks,
            }))
        })
        .collect::<Option<Vec<_>>>()?;
    // The copy pads a partial date to 1 January.
    let date = release["ReleaseDate"].as_str()?;
    let date = date.strip_suffix("-01-01").unwrap_or(date);
    Some(serde_json::json!({
        "id": edition, "title": release["Title"].as_str().or(value["title"].as_str())?,
        "date": date, "release-group": {"id": group},
        "artist-credit": [{"name": artist["name"], "artist": {"id": artist["id"], "name": artist["name"]}}],
        "label-info": release["Label"][0].as_str()
            .map(|label| vec![serde_json::json!({"label": {"name": label}})]),
        "media": media,
    }))
}

fn names(values: &Value) -> Vec<Value> {
    values
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|name| !name.trim().is_empty() && name.len() <= 1024)
        .map(|name| serde_json::json!({"name": name}))
        .collect()
}

/// An artist record with the fields an artist page shows.
pub fn artist_page(value: &Value, expected_id: &str) -> Option<Value> {
    let mut row = artist(value).filter(|row| row["id"].as_str() == Some(expected_id))?;
    row["aliases"] = names(&value["artistaliases"]).into();
    row["genres"] = names(&value["genres"]).into();
    row["overview"] = value["overview"]
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty() && text.len() <= 20_000)
        .into();
    Some(row)
}

/// The artist's album list. Credits stay absent: the list does not say which
/// albums are joint ones.
pub fn release_groups(value: &Value, expected_id: &str, limit: usize) -> Option<Value> {
    if value["id"].as_str()? != expected_id {
        return None;
    }
    let albums = value["Albums"].as_array()?;
    let rows: Vec<_> = albums
        .iter()
        .take(limit)
        .filter_map(|album| {
            let id = album["Id"]
                .as_str()
                .filter(|id| burrata_store::spotify_mb_crosswalk::valid_mbid(id))?;
            let title = album["Title"]
                .as_str()
                .filter(|title| !title.trim().is_empty() && title.len() <= 1024)?;
            Some(serde_json::json!({
                "id": id, "title": title, "primary-type": album["Type"],
                "secondary-types": album["SecondaryTypes"],
                "first-release-date": album["ReleaseDate"].as_str().filter(|date| !date.is_empty()),
            }))
        })
        .collect();
    Some(serde_json::json!({"release-groups": rows, "truncated": rows.len() < albums.len()}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn album_keeps_relations_and_artwork_from_a_member_edition() {
        let edition = "00000000-0000-4000-8000-000000000003";
        let cover = format!("https://coverartarchive.org/release/{edition}/1234-1200.jpg");
        let other = "https://coverartarchive.org/release/00000000-0000-4000-8000-000000000004/5678-1200.jpg";
        let album = serde_json::json!({
            "id":"00000000-0000-4000-8000-000000000002",
            "title":"Album",
            "artistid":"00000000-0000-4000-8000-000000000001",
            "artists":[{"id":"00000000-0000-4000-8000-000000000001","artistname":"Artist","links":[]}],
            "links":[{"target":"https://open.spotify.com/album/123","type":"streaming"}],
            "Releases":[{"Id":edition}],
            "images":[{"CoverType":"Cover","remoteUrl":other},{"CoverType":"Cover","remoteUrl":cover}],
        });
        let normalized = super::album(&album).unwrap();
        assert_eq!(
            normalized["lidarr-cover"],
            cover.replace("-1200.jpg", "-250.jpg")
        );
        assert_eq!(
            normalized["relations"][0]["url"]["resource"],
            "https://open.spotify.com/album/123"
        );
    }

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
    fn group_fixture() -> Value {
        serde_json::json!({
            "id":"00000000-0000-4000-8000-000000000001", "title":"Album",
            "artistid":"00000000-0000-4000-8000-000000000002",
            "artists":[{"id":"00000000-0000-4000-8000-000000000002","artistname":"Artist","links":[]}],
            "Releases":[{"Id":"00000000-0000-4000-8000-000000000003", "Status":"Official", "ReleaseDate":"2020-01-01", "TrackCount":1,
                "Media":[{"Position":1}], "Tracks":[{"Id":"00000000-0000-4000-8000-000000000004", "RecordingId":"00000000-0000-4000-8000-000000000005", "ArtistId":"00000000-0000-4000-8000-000000000002", "TrackName":"Song", "MediumNumber":1, "TrackPosition":1}]}]
        })
    }
    #[test]
    fn release_group_accepts_complete_exact_edition_and_rejects_wrong_id() {
        let group = group_fixture();
        let id = group["id"].as_str().unwrap();
        let normalized = release_group(&group, id).unwrap();
        assert_eq!(normalized["releases"][0]["id"], group["Releases"][0]["Id"]);
        assert!(release_group(&group, "00000000-0000-4000-8000-000000000099").is_none());
    }
    #[test]
    fn release_group_rejects_incomplete_or_joint_credits() {
        let mut group = group_fixture();
        let id = group["id"].as_str().unwrap().to_owned();
        group["Releases"][0]["TrackCount"] = 2.into();
        assert!(release_group(&group, &id).is_none());
        group = group_fixture();
        group["artists"].as_array_mut().unwrap().push(serde_json::json!({"id":"00000000-0000-4000-8000-000000000006","artistname":"Other","links":[]}));
        assert!(release_group(&group, &id).is_none());
        group = group_fixture();
        group["Releases"][0]["Tracks"][0]["ArtistId"] =
            "00000000-0000-4000-8000-000000000006".into();
        assert!(release_group(&group, &id).is_none());
    }
}
