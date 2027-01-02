use crate::{
    isrc_crosswalk,
    matching::normalize,
    models::Track,
    recording_identity::{normalize_isrc, RecordingIdentity},
};
use reqwest::{redirect::Policy, Url};
use serde_json::{json, Value};
use std::time::Duration;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);
const DEEZER_MAX_INDEX: usize = 10_000;
const ITUNES_LIMIT: usize = 50;
const LOOKUP_BODY_LIMIT: usize = 256 * 1024;

/// Space lookups by id over all callers together, as Deezer's requests are. Apple asks for
/// about twenty a minute. A turn further away than a request may take is refused.
async fn lookup_turn(provider: &str) -> Result<(), &'static str> {
    static NEXT: std::sync::Mutex<[Option<tokio::time::Instant>; 2]> =
        std::sync::Mutex::new([None, None]);
    let (slot, interval) = if provider == "itunes" {
        (0, Duration::from_secs(3))
    } else {
        (1, Duration::from_millis(250))
    };
    let start = {
        let mut next = NEXT.lock().unwrap_or_else(|e| e.into_inner());
        let now = tokio::time::Instant::now();
        let start = next[slot].map_or(now, |next| next.max(now));
        if start - now > REQUEST_TIMEOUT {
            return Err("Too many lookups; try again shortly");
        }
        next[slot] = Some(start + interval);
        start
    };
    tokio::time::sleep_until(start).await;
    Ok(())
}

async fn bounded_json(mut response: reqwest::Response) -> Option<Value> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len() + chunk.len() > LOOKUP_BODY_LIMIT {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).ok()
}

/// Recover a metadata lead for a catalog track without an ISRC. This does
/// not produce an audio candidate; playback still verifies the recording.
pub async fn find_deezer_release_recording(
    track: &Track,
    deadline: tokio::time::Instant,
) -> Option<isrc_crosswalk::CrosswalkRecording> {
    let identity = RecordingIdentity::from_track(track);
    let album = track.album.as_deref()?;
    if track.provider != "spotify"
        || identity.isrc.is_some()
        || identity.identifier_conflict
        || identity.credits.len() > 1
        || !track
            .duration_seconds
            .is_some_and(|seconds| seconds.is_finite() && seconds > 0.)
        || [
            "isrc",
            "artist",
            "title",
            "version",
            "album",
            "durationSeconds",
            "trackNumber",
            "discNumber",
        ]
        .iter()
        .any(|field| track.provenance["manualFields"][*field] == true)
    {
        return None;
    }
    let query = format!("{} {} {}", track.title, track.artist, album);
    if query.len() > 400 || query.chars().any(char::is_control) {
        return None;
    }
    let page =
        isrc_crosswalk::fetch_path("/search", &[("q", query), ("limit", "8".into())], deadline)
            .await
            .ok()?;
    let candidates = page["data"].as_array()?;
    if page["next"].as_str().is_some_and(|next| !next.is_empty())
        || page["total"]
            .as_u64()
            .is_some_and(|total| total > candidates.len() as u64)
    {
        return None;
    }
    let mut rows = candidates
        .iter()
        .take(8)
        .filter_map(deezer_track)
        .filter(|candidate| same_deezer_release_recording(track, candidate));
    let candidate = rows.next()?;
    if rows.next().is_some() {
        return None;
    }
    let id = candidate.provider_id.parse::<u64>().ok()?;
    let body = isrc_crosswalk::fetch_path(&format!("/track/{id}"), &[], deadline)
        .await
        .ok()?;
    let detail = deezer_track(&body)?;
    let (_, recording) = bind_deezer_detail(&candidate, id, &body)?;
    (same_deezer_release_recording(track, &detail)
        && recording.track_position.is_some()
        && (track.disc_number.is_none() || recording.disk_number == track.disc_number))
        .then_some(recording)
}

fn same_deezer_release_recording(request: &Track, candidate: &Track) -> bool {
    let same_name = |left: &str, right: &str| {
        let left = normalize(left);
        !left.is_empty() && left == normalize(right)
    };
    same_name(&request.title, &candidate.title)
        && same_name(&request.artist, &candidate.artist)
        && request
            .album
            .as_deref()
            .zip(candidate.album.as_deref())
            .is_some_and(|(left, right)| same_name(left, right))
        && request
            .version
            .as_deref()
            .map(normalize)
            .unwrap_or_default()
            == candidate
                .version
                .as_deref()
                .map(normalize)
                .unwrap_or_default()
        && request
            .duration_seconds
            .zip(candidate.duration_seconds)
            .is_some_and(|(left, right)| (left - right).abs() <= 1.5)
        && request
            .track_number
            .zip(candidate.track_number)
            .is_none_or(|(left, right)| left == right)
        && request
            .disc_number
            .zip(candidate.disc_number)
            .is_none_or(|(left, right)| left == right)
}

/// Deezer's search page omits identifiers and release position. Read the exact
/// catalog item only when its recording is selected for resolution.
pub async fn enrich_deezer_search_track(
    track: &Track,
    deadline: tokio::time::Instant,
) -> Option<(Track, isrc_crosswalk::CrosswalkRecording)> {
    let id = track.provider_id.parse::<u64>().ok().filter(|id| *id > 0)?;
    if track.provider != "deezer"
        || track.id != format!("deezer:{id}")
        || track.source_url != format!("https://www.deezer.com/track/{id}")
        || [
            "isrc",
            "artist",
            "title",
            "version",
            "album",
            "durationSeconds",
        ]
        .iter()
        .any(|field| track.provenance["manualFields"][*field] == true)
    {
        return None;
    }
    let body = isrc_crosswalk::fetch_path(&format!("/track/{id}"), &[], deadline)
        .await
        .ok()?;
    bind_deezer_detail(track, id, &body)
}

fn bind_deezer_detail(
    track: &Track,
    id: u64,
    body: &Value,
) -> Option<(Track, isrc_crosswalk::CrosswalkRecording)> {
    let isrc = normalize_isrc(body["isrc"].as_str()?)?;
    let detail = isrc_crosswalk::parse(&isrc, body)?;
    let identity = RecordingIdentity::from_track(track);
    let version = text_field(&body["title_version"]);
    if detail.deezer_id != id
        || normalize(&detail.title) != normalize(&track.title)
        || normalize(&detail.artist) != normalize(&track.artist)
        || !detail.consistent_with(track)
        || identity.identifier_conflict
        || identity
            .isrc
            .as_deref()
            .is_some_and(|known| known != isrc.as_str())
        || track
            .version
            .as_deref()
            .zip(version.as_deref())
            .is_some_and(|(requested, observed)| normalize(requested) != normalize(observed))
    {
        return None;
    }
    let mut enriched = track.clone();
    enriched.isrc = Some(isrc);
    enriched
        .duration_seconds
        .get_or_insert(f64::from(detail.duration_seconds));
    if enriched.album.is_none() {
        enriched.album = detail.album.clone();
    }
    if enriched.album.as_deref().map(normalize) == detail.album.as_deref().map(normalize) {
        enriched.track_number = enriched.track_number.or(detail.track_position);
        enriched.disc_number = enriched.disc_number.or(detail.disk_number);
    }
    enriched.version = enriched.version.or(version);
    enriched.release_date = enriched
        .release_date
        .or_else(|| release_date(&body["release_date"]));
    Some((enriched, detail))
}

/// Songs a test's "provider" knows by id.
#[cfg(any(test, feature = "test-support"))]
pub static TEST_LOOKUPS: std::sync::Mutex<Vec<Track>> = std::sync::Mutex::new(Vec::new());

/// The providers whose songs can be looked up again by id alone, with no account.
pub fn public_id_lookup(id: &str) -> bool {
    id.split_once(':')
        .is_some_and(|(provider, item)| match provider {
            "youtube" | "youtube-music" => {
                item.len() == 11
                    && item
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            }
            // One spelling per song: no sign, no leading zero.
            "deezer" | "itunes" => item
                .parse::<u64>()
                .is_ok_and(|n| n > 0 && n.to_string() == item),
            _ => false,
        })
}

/// One song of the public internet by its id ([`public_id_lookup`]); None when there is no such song.
pub async fn public_track_by_id(id: &str) -> Result<Option<Track>, String> {
    if !public_id_lookup(id) {
        return Ok(None);
    }
    #[cfg(any(test, feature = "test-support"))]
    {
        let known = TEST_LOOKUPS.lock().unwrap_or_else(|e| e.into_inner());
        return Ok(known.iter().find(|track| track.id == id).cloned());
    }
    #[allow(unreachable_code)]
    {
        let (provider, item) = id.split_once(':').unwrap_or_default();
        if provider == "deezer" {
            let deadline = tokio::time::Instant::now() + REQUEST_TIMEOUT;
            let body = isrc_crosswalk::fetch_path(&format!("/track/{item}"), &[], deadline)
                .await
                .map_err(|_| "Could not look up this song")?;
            return Ok(deezer_track(&body).filter(|track| track.id == id));
        }
        let request = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .redirect(Policy::none())
            .build()
            .map_err(|_| "Could not look up this song")?;
        let watch = format!("https://www.youtube.com/watch?v={item}");
        let request = if provider == "itunes" {
            request
                .get("https://itunes.apple.com/lookup")
                .query(&[("id", item), ("country", "US")])
        } else {
            request
                .get("https://www.youtube.com/oembed")
                .query(&[("url", watch.as_str()), ("format", "json")])
        };
        lookup_turn(provider).await?;
        let response = request
            .send()
            .await
            .map_err(|_| "Could not look up this song")?;
        // YouTube answers 400, 401, 403 or 404 for a video that is not public.
        if response.status().is_client_error() && response.status().as_u16() != 429 {
            return Ok(None);
        }
        let response = response
            .error_for_status()
            .map_err(|_| "Could not look up this song")?;
        let body = bounded_json(response)
            .await
            .ok_or("Could not look up this song")?;
        if provider == "itunes" {
            return Ok(body["results"]
                .as_array()
                .and_then(|rows| rows.iter().find_map(itunes_track))
                .filter(|track| track.id == id));
        }
        Ok(text_field(&body["title"]).map(|title| {
            let channel = text_field(&body["author_name"]).unwrap_or_default();
            Track {
                id: id.to_owned(),
                provider: provider.into(),
                provider_id: item.into(),
                source_url: watch,
                title,
                artist: channel
                    .strip_suffix(" - Topic")
                    .unwrap_or(&channel)
                    .to_owned(),
                ..Track::default()
            }
        }))
    }
}

pub(super) async fn search_deezer(
    query: &str,
    isrc: Option<&str>,
    cursor: Option<&str>,
    limit: usize,
) -> Result<(Vec<Track>, Option<String>), String> {
    let deadline = tokio::time::Instant::now() + REQUEST_TIMEOUT;
    if let Some(isrc) = isrc {
        let isrc = normalize_isrc(isrc).ok_or("Invalid ISRC")?;
        if cursor.is_some() {
            return Err("Invalid Deezer search cursor".into());
        }
        let body = isrc_crosswalk::fetch_path(&format!("/track/isrc:{isrc}"), &[], deadline)
            .await
            .map_err(|_| "Could not look up this recording in Deezer")?;
        let track =
            deezer_track(&body).filter(|track| track.isrc.as_deref() == Some(isrc.as_str()));
        return Ok((track.into_iter().collect(), None));
    }

    let index = match cursor {
        Some(cursor) => cursor
            .strip_prefix("dz1:")
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|index| (1..DEEZER_MAX_INDEX).contains(index))
            .ok_or("Invalid Deezer search cursor")?,
        None => 0,
    };
    let limit = limit.min(DEEZER_MAX_INDEX - index);
    let body = isrc_crosswalk::fetch_path(
        "/search",
        &[
            ("q", query.to_owned()),
            ("index", index.to_string()),
            ("limit", limit.to_string()),
        ],
        deadline,
    )
    .await
    .map_err(|_| "Could not search Deezer")?;
    let rows = body["data"]
        .as_array()
        .ok_or("Deezer search returned an invalid page")?;
    let count = rows.len().min(limit);
    let next_index = index + count;
    // Continue on the fixed API origin without forwarding a returned URL.
    let next = (count > 0
        && next_index < DEEZER_MAX_INDEX
        && body["next"].as_str().is_some_and(|next| !next.is_empty()))
    .then(|| format!("dz1:{next_index}"));
    Ok((
        rows.iter().take(count).filter_map(deezer_track).collect(),
        next,
    ))
}

pub(super) async fn search_itunes(query: &str) -> Result<Vec<Track>, String> {
    let limit = ITUNES_LIMIT.to_string();
    let body = reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .redirect(Policy::none())
        .build()
        .map_err(|_| "Could not initialize iTunes Search")?
        .get("https://itunes.apple.com/search")
        .query(&[
            ("term", query),
            ("media", "music"),
            ("entity", "song"),
            ("country", "US"),
            ("limit", limit.as_str()),
        ])
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|_| "Could not search iTunes")?
        .json::<Value>()
        .await
        .map_err(|_| "iTunes Search returned an invalid page")?;
    let rows = body["results"]
        .as_array()
        .ok_or("iTunes Search returned an invalid page")?;
    Ok(rows
        .iter()
        .take(ITUNES_LIMIT)
        .filter_map(itunes_track)
        .collect())
}

fn deezer_track(row: &Value) -> Option<Track> {
    let id = positive_number(&row["id"])?;
    let title = text_field(&row["title"])?;
    let artist = text_field(&row["artist"]["name"])?;
    let album_id = positive_number(&row["album"]["id"]);
    let artwork_url = ["cover_medium", "cover_big", "cover"]
        .iter()
        .find_map(|key| artwork(&row["album"][*key], "dzcdn.net"));
    let isrc = row["isrc"].as_str().and_then(normalize_isrc);
    Some(Track {
        id: format!("deezer:{id}"),
        provider: "deezer".into(),
        provider_id: id.to_string(),
        source_url: format!("https://www.deezer.com/track/{id}"),
        artist,
        title,
        version: text_field(&row["title_version"]),
        album: text_field(&row["album"]["title"]),
        track_number: position(&row["track_position"]),
        disc_number: position(&row["disk_number"]),
        release_date: release_date(&row["release_date"]),
        duration_seconds: duration(&row["duration"], 1),
        artwork_url,
        isrc,
        provenance: provenance("deezer", id, album_id),
        ..Track::default()
    })
}

fn itunes_track(row: &Value) -> Option<Track> {
    if row["kind"].as_str() != Some("song") {
        return None;
    }
    let id = positive_number(&row["trackId"])?;
    let title = text_field(&row["trackName"])?;
    let artist = text_field(&row["artistName"])?;
    let album_id = positive_number(&row["collectionId"]);
    let artwork_url = ["artworkUrl100", "artworkUrl60"].iter().find_map(|key| {
        artwork(&row[*key], "mzstatic.com").or_else(|| artwork(&row[*key], "itunes.apple.com"))
    });
    Some(Track {
        id: format!("itunes:{id}"),
        provider: "itunes".into(),
        provider_id: id.to_string(),
        source_url: format!("https://music.apple.com/us/song/{id}"),
        artist,
        title,
        album: text_field(&row["collectionName"]),
        track_number: position(&row["trackNumber"]),
        track_total: position(&row["trackCount"]),
        disc_number: position(&row["discNumber"]),
        disc_total: position(&row["discCount"]),
        duration_seconds: duration(&row["trackTimeMillis"], 1_000),
        release_date: release_date(&row["releaseDate"]),
        genre: text_field(&row["primaryGenreName"]),
        artwork_url,
        provenance: provenance("itunes", id, album_id),
        ..Track::default()
    })
}

fn provenance(provider: &str, id: u64, album_id: Option<u64>) -> Value {
    let mut catalog =
        json!({ "provider": provider, "providerId": id.to_string(), "verified": true });
    if let Some(id) = album_id {
        catalog["albumId"] = Value::String(id.to_string());
    }
    json!({ "catalog": catalog })
}

fn text_field(value: &Value) -> Option<String> {
    let value = value.as_str()?.trim();
    (!value.is_empty() && value.len() <= 512 && !value.chars().any(char::is_control))
        .then(|| value.to_owned())
}

fn positive_number(value: &Value) -> Option<u64> {
    value.as_u64().filter(|value| *value > 0)
}

fn position(value: &Value) -> Option<u32> {
    u32::try_from(positive_number(value)?).ok()
}

fn duration(value: &Value, units_per_second: u64) -> Option<f64> {
    positive_number(value)
        .filter(|value| *value <= 86_400 * units_per_second)
        .map(|value| value as f64 / units_per_second as f64)
}

fn release_date(value: &Value) -> Option<String> {
    let value = value.as_str()?.split('T').next()?;
    chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()?;
    Some(value.to_owned())
}

fn artwork(value: &Value, domain: &str) -> Option<String> {
    let url = Url::parse(value.as_str()?).ok()?;
    let host = url.host_str()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || (host != domain
            && !host
                .strip_suffix(domain)
                .is_some_and(|prefix| prefix.ends_with('.')))
    {
        return None;
    }
    Some(url.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_song_has_one_lookup_id() {
        assert!(public_id_lookup("deezer:7"));
        for other in ["deezer:007", "deezer:+7", "itunes:07", "itunes:0"] {
            assert!(!public_id_lookup(other), "{other}");
        }
    }

    #[test]
    fn release_crosswalk_keeps_version_duration_and_position_constraints() {
        let request = Track {
            title: "La Rumba".into(),
            artist: "Gypsy Flamenco".into(),
            album: Some("Éxitos Alrededor Del Mundo, Vol 2".into()),
            duration_seconds: Some(310.948),
            track_number: Some(7),
            disc_number: Some(1),
            ..Track::default()
        };
        let candidate = deezer_track(&json!({
            "id":3212120441_u64,"title":"La Rumba","artist":{"name":"Gypsy flamenco"},
            "album":{"title":"Éxitos Alrededor Del Mundo , Vol 2"},"duration":310,
            "track_position":7,"disk_number":1
        }))
        .unwrap();
        assert!(same_deezer_release_recording(&request, &candidate));
        assert!(!same_deezer_release_recording(
            &request,
            &Track {
                track_number: Some(8),
                ..candidate.clone()
            }
        ));
        assert!(!same_deezer_release_recording(
            &request,
            &Track {
                version: Some("Live".into()),
                ..candidate.clone()
            }
        ));
        assert!(!same_deezer_release_recording(
            &request,
            &Track {
                duration_seconds: Some(300.),
                ..candidate
            }
        ));
    }

    #[test]
    fn public_catalog_rows_carry_recording_metadata_without_promoting_previews_to_audio() {
        let deezer = deezer_track(&json!({
            "id": 12, "title": "Song (Live)", "title_version": "Live",
            "artist": {"name": "Artist"}, "duration": 201,
            "album": {"id": 42, "title": "Concert", "cover_medium": "https://cdn-images.dzcdn.net/album.jpg"},
            "isrc": "US-ABC-12-34567", "preview": "https://example.com/preview.mp3",
            "track_position": 4, "disk_number": 1,
        }))
        .unwrap();
        assert_eq!(deezer.id, "deezer:12");
        assert_eq!(deezer.isrc.as_deref(), Some("USABC1234567"));
        assert_eq!(deezer.track_number, Some(4));
        assert_eq!(deezer.version.as_deref(), Some("Live"));
        assert!(deezer.artwork_url.is_some());
        assert!(deezer.preview_url.is_none());
        assert!(deezer.provenance.get("audioCandidate").is_none());

        let itunes = itunes_track(&json!({
            "kind": "song", "trackId": 34, "trackName": "Song", "artistName": "Artist",
            "collectionId": 52, "collectionName": "Album", "trackTimeMillis": 201500,
            "discNumber": 2, "trackNumber": 5, "releaseDate": "2025-04-25T12:00:00Z",
            "artworkUrl100": "https://outside-mzstatic.com/album.jpg",
            "previewUrl": "https://example.com/preview.m4a",
        }))
        .unwrap();
        assert_eq!(itunes.id, "itunes:34");
        assert_eq!(itunes.duration_seconds, Some(201.5));
        assert_eq!(itunes.disc_number, Some(2));
        assert_eq!(itunes.track_number, Some(5));
        assert_eq!(itunes.release_date.as_deref(), Some("2025-04-25"));
        assert!(itunes.artwork_url.is_none());
        assert!(itunes.preview_url.is_none());
        assert!(itunes.isrc.is_none());
        assert!(itunes.provenance.get("audioCandidate").is_none());
        assert!(itunes_track(&json!({"kind":"music-video","trackId":123})).is_none());
    }

    #[test]
    fn deezer_details_enrich_only_the_same_catalog_recording_and_release() {
        let track = deezer_track(&json!({
            "id": 12, "title": "Song", "artist": {"name": "Artist"}, "duration": 201,
            "album": {"id": 42, "title": "Album"},
        }))
        .unwrap();
        let mut detail = json!({
            "id": 12, "title":"Song", "artist":{"name":"Artist"}, "duration":201,
            "isrc":"USABC1234567", "album":{"title":"Album"}, "track_position":4, "disk_number":1,
        });
        let (enriched, _) = bind_deezer_detail(&track, 12, &detail).unwrap();
        assert_eq!(enriched.isrc.as_deref(), Some("USABC1234567"));
        assert_eq!(enriched.track_number, Some(4));

        detail["album"]["title"] = json!("Single");
        let (enriched, _) = bind_deezer_detail(&track, 12, &detail).unwrap();
        assert_eq!(enriched.album.as_deref(), Some("Album"));
        assert_eq!(enriched.track_number, None);

        detail["id"] = json!(13);
        assert!(bind_deezer_detail(&track, 12, &detail).is_none());
        detail["id"] = json!(12);
        detail["duration"] = json!(179);
        assert!(bind_deezer_detail(&track, 12, &detail).is_none());
    }
}
