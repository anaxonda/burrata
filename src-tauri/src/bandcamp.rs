//! Resolve publicly streamable artist-hosted Bandcamp tracks.
//! Automatic discovery and recording verification live in bandcamp_fallback.

use crate::models::{Candidate, Track};
use reqwest::Url;
use serde_json::Value;
use std::net::SocketAddr;
use tokio::{sync::watch, time::Instant};

fn has_explicit_port(raw: &str) -> bool {
    raw.split_once("://")
        .map(|(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or_default())
        .is_some_and(|authority| authority.rsplit_once(':').is_some())
}

#[derive(Debug)]
pub(crate) struct TrackAudio {
    pub provider_id: String,
    pub page_metadata: Value,
    pub title: String,
    pub artist: String,
    pub album_url: Option<Url>,
    pub album_id: Option<u64>,
    pub band_id: Option<u64>,
    pub duration_seconds: f64,
    pub stream_url: Url,
    pub stream_addresses: Vec<SocketAddr>,
}

pub(crate) fn playback_enabled() -> bool {
    std::env::var("BURRATA_BANDCAMP_PLAYBACK")
        .ok()
        .or_else(|| std::env::var("BURRATA_EXPERIMENTAL_BANDCAMP_PLAYBACK").ok())
        .is_none_or(|value| value == "1")
}

pub(crate) fn validate_track_page_url(raw: &str) -> Result<Url, String> {
    validate_page_url(raw, "track")
}
pub(crate) fn validate_album_page_url(raw: &str) -> Result<Url, String> {
    validate_page_url(raw, "album")
}

pub(crate) fn is_original_browser_track_link(track: &Track) -> bool {
    let provenance = &track.provenance;
    if track.provider != "bandcamp"
        || provenance["browserImport"] != true
        || provenance["captureProvider"] != "bandcamp"
        || !matches!(
            provenance["sourceKind"].as_str(),
            Some("album" | "playlist" | "collection")
        )
        || provenance["playbackMode"] != "lookup"
        || ["playbackMode", "sourceUrl", "durationSeconds", "album"]
            .iter()
            .any(|field| {
                let value = &provenance["manualFields"][*field];
                !value.is_null() && value != false
            })
        || has_manual_identity_conflict(track)
        || track.asset_id.is_some()
        || !provenance["portablePlaybackSource"].is_null()
    {
        return false;
    }
    let Ok(page) = validate_track_page_url(&track.source_url) else {
        return false;
    };
    let digest = <sha2::Sha256 as sha2::Digest>::digest(page.as_str().as_bytes());
    page.as_str() == track.source_url
        && track.provider_id == format!("{digest:x}")
        && track.id.strip_prefix("bandcamp:") == Some(track.provider_id.as_str())
}

/// Whether this request has enough saved, exact Bandcamp identity to justify a
/// fresh page fetch for direct-source playback. This deliberately ignores
/// candidate source metadata; it is only a request-side gate.
pub(crate) fn is_exact_direct_source_request(track: &Track, candidate: &Candidate) -> bool {
    track.duration_seconds.is_none()
        && has_explicit_source_intent(track)
        && exact_source_request_fields_match(track, candidate)
}

fn exact_source_request_fields_match(track: &Track, candidate: &Candidate) -> bool {
    let Some(provider_id) = canonical_numeric_track_id(track) else {
        return false;
    };
    if candidate.provider != "bandcamp"
        || !candidate.id.is_empty() && candidate.id != track.id
        || candidate.url != track.source_url
        || track.playback_range.is_some()
        || track.local_path.is_some()
        || track.asset_id.is_some()
        || track
            .version
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
        || crate::recording_identity::parse_title(&track.title)
            .version
            .is_some()
        || has_isrc_evidence(track)
        || track.title.trim().is_empty()
        || track.artist.trim().is_empty()
        || track.title.len() > 512
        || track.artist.len() > 512
        || has_manual_identity_conflict(track)
        || has_unverifiable_artist_credits(track)
        || track.id != format!("bandcamp:{provider_id}")
    {
        return false;
    }
    let Ok(page) = validate_track_page_url(&track.source_url) else {
        return false;
    };
    page.as_str() == track.source_url && candidate.url == page.as_str()
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ArtistReleaseSource {
    band_id: String,
    release_id: String,
    release_url: String,
    kind: ArtistReleaseKind,
    track_id: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum ArtistReleaseKind {
    Album,
    Track,
}

fn artist_release_source(track: &Track, candidate: &Candidate) -> Option<ArtistReleaseSource> {
    if track.provider != "bandcamp" || !exact_source_request_fields_match(track, candidate) {
        return None;
    }
    track
        .duration_seconds
        .filter(|duration| (1.0..=86_400.0).contains(duration))?;
    let source: ArtistReleaseSource =
        serde_json::from_value(track.provenance.get("bandcampArtistRelease")?.clone()).ok()?;
    canonical_numeric_id(&source.band_id)?;
    canonical_numeric_id(&source.release_id)?;
    let page = validate_track_page_url(&track.source_url).ok()?;
    let release_matches = match source.kind {
        ArtistReleaseKind::Album => validate_album_page_url(&source.release_url)
            .ok()
            .is_some_and(|album| {
                album.as_str() == source.release_url && page.origin() == album.origin()
            }),
        ArtistReleaseKind::Track => {
            source.release_id == source.track_id && page.as_str() == source.release_url
        }
    };
    (source.track_id == track.provider_id && release_matches).then_some(source)
}

pub(crate) fn needs_fresh_exact_source(track: &Track, candidate: &Candidate) -> bool {
    is_exact_direct_source_request(track, candidate)
        || artist_release_source(track, candidate).is_some()
}

pub(crate) fn requires_exact_download_proof(track: &Track, candidate: &Candidate) -> bool {
    needs_fresh_exact_source(track, candidate)
        || track.provider == "bandcamp"
            && candidate.provider == "bandcamp"
            && (track.id == candidate.id || track.source_url == candidate.url)
            && track.provenance.get("bandcampArtistRelease").is_some()
}

pub(crate) fn requires_artist_release_proof(track: &Track, candidate: &Candidate) -> bool {
    artist_release_source(track, candidate).is_some()
}

/// Direct-source proof from one fresh Bandcamp track-page extraction. No
/// caller or cached candidate metadata participates in this identity check.
pub(crate) fn exact_direct_source_identity_matches(
    track: &Track,
    candidate: &Candidate,
    audio: &crate::acquisition::PreviewAudio,
) -> bool {
    if candidate.id != track.id {
        return false;
    }
    let release = artist_release_source(track, candidate);
    if release.is_none() && !is_exact_direct_source_request(track, candidate) {
        return false;
    }
    let Some(metadata) = audio.source_metadata.as_ref() else {
        return false;
    };
    let Some(track_title) = metadata["track"].as_str() else {
        return false;
    };
    let Some(page_artist) = metadata["artist"].as_str() else {
        return false;
    };
    let Some(resolved_title) = audio.resolved_title.as_deref() else {
        return false;
    };
    let Some(duration) = audio.duration_seconds else {
        return false;
    };
    if let Some(release) = release {
        let release_verified = match release.kind {
            ArtistReleaseKind::Album => {
                metadata["albumId"].as_u64() == canonical_numeric_id(&release.release_id)
                    && metadata["albumUrl"]
                        .as_str()
                        .and_then(|raw| validate_album_page_url(raw).ok())
                        .zip(validate_album_page_url(&release.release_url).ok())
                        .is_some_and(|(fresh, saved)| fresh.origin() == saved.origin())
            }
            ArtistReleaseKind::Track => {
                audio.resolved_provider_id.as_deref() == Some(release.release_id.as_str())
            }
        };
        if !release_verified
            || metadata["bandId"].as_u64() != canonical_numeric_id(&release.band_id)
            || track
                .duration_seconds
                .is_none_or(|expected| (duration - expected).abs() > 1.0)
        {
            return false;
        }
    }
    validate_stream_url(&audio.url, &track.provider_id).is_ok()
        && metadata["provider"].as_str() == Some("bandcamp")
        && metadata["identityMetadataUncertain"].as_bool() != Some(true)
        && audio.resolved_provider_id.as_deref() == Some(track.provider_id.as_str())
        && crate::matching::normalize(track_title) == crate::matching::normalize(&track.title)
        && crate::matching::normalize(page_artist) == crate::matching::normalize(&track.artist)
        && singleton_primary_credit_matches(track, page_artist)
        && crate::matching::normalize(resolved_title)
            == crate::matching::normalize(&format!("{} - {}", track.artist, track.title))
        && duration.is_finite()
        && (1.0..=86_400.0).contains(&duration)
}

fn canonical_numeric_track_id(track: &Track) -> Option<&str> {
    let value = track.provider_id.as_str();
    canonical_numeric_id(value).map(|_| value)
}

fn canonical_numeric_id(value: &str) -> Option<u64> {
    let numeric = value.parse::<u64>().ok().filter(|id| *id > 0)?;
    (numeric.to_string() == value).then_some(numeric)
}

pub(crate) fn page_band_id(html: &str) -> Option<u64> {
    let document = scraper::Html::parse_document(html);
    let selector = scraper::Selector::parse("script[data-band]").ok()?;
    let mut markers = document.select(&selector);
    let data = markers.next()?.value().attr("data-band")?;
    if markers.next().is_some() {
        return None;
    }
    serde_json::from_str::<Value>(data).ok()?["id"]
        .as_u64()
        .filter(|id| *id > 0)
}

fn has_explicit_source_intent(track: &Track) -> bool {
    track.provenance["playbackMode"].as_str() == Some("source")
        || track.provenance["explicitSourceLock"].as_bool() == Some(true)
        || track.provenance["userSelectedSource"].as_bool() == Some(true)
}

fn has_manual_identity_conflict(track: &Track) -> bool {
    let Some(fields) = track.provenance.get("manualFields") else {
        return false;
    };
    let Some(fields) = fields.as_object() else {
        return !fields.is_null();
    };
    ["title", "artist", "artistCredits", "version", "isrc"]
        .iter()
        .any(|field| fields.get(*field).is_some_and(|value| value != false))
}

fn has_isrc_evidence(track: &Track) -> bool {
    let identity = crate::recording_identity::RecordingIdentity::from_track(track);
    track
        .isrc
        .as_deref()
        .is_some_and(|value| !value.trim().is_empty())
        || identity.isrc.is_some()
        || identity.identifier_conflict
        || [
            track
                .provenance
                .get("catalog")
                .and_then(|value| value.get("isrc")),
            track
                .provenance
                .get("remoteCatalog")
                .and_then(|value| value.get("isrc")),
            track
                .provenance
                .get("recordingContext")
                .and_then(|value| value.get("isrc")),
            track
                .provenance
                .get("recognitionIdentifiers")
                .and_then(|value| value.get("isrc")),
        ]
        .into_iter()
        .flatten()
        .any(|value| value.as_str().is_some_and(|value| !value.trim().is_empty()))
        || match track
            .provenance
            .get("catalog")
            .and_then(|value| value.get("isrcs"))
        {
            None | Some(Value::Null) => false,
            Some(Value::Array(values)) => !values.is_empty(),
            Some(_) => true,
        }
}

fn has_unverifiable_artist_credits(track: &Track) -> bool {
    let identity = crate::recording_identity::RecordingIdentity::from_track(track);
    identity.credits.len() > 1 || singleton_credit_names(track).is_none()
}

fn singleton_primary_credit_matches(track: &Track, page_artist: &str) -> bool {
    let identity = crate::recording_identity::RecordingIdentity::from_track(track);
    let Some(names) = singleton_credit_names(track) else {
        return false;
    };
    let primary_identity = match identity.credits.as_slice() {
        [] => names.is_empty(),
        [credit] => {
            crate::recording_identity::is_primary_performer_role(&credit.role)
                && crate::matching::normalize(&credit.name)
                    == crate::matching::normalize(page_artist)
        }
        _ => false,
    };
    primary_identity
        && names
            .iter()
            .all(|name| crate::matching::normalize(name) == crate::matching::normalize(page_artist))
}

fn singleton_credit_names(track: &Track) -> Option<Vec<String>> {
    let sources = [
        track.provenance.get("artistCredits"),
        track
            .provenance
            .get("catalog")
            .and_then(|value| value.get("artists")),
        track
            .provenance
            .get("remoteCatalog")
            .and_then(|value| value.get("artistRefs")),
    ];
    let mut names = Vec::new();
    for source in sources.into_iter().flatten() {
        match source {
            Value::Null => {}
            Value::Array(rows) if rows.is_empty() => {}
            Value::Array(rows) if rows.len() == 1 => {
                let row = rows.first()?;
                let name = row
                    .get("name")
                    .and_then(Value::as_str)
                    .or_else(|| row.get("creditedAs").and_then(Value::as_str))?
                    .trim();
                if name.is_empty() || name.len() > 512 || name.chars().any(char::is_control) {
                    return None;
                }
                if let Some(role) = row.get("role") {
                    if !role.is_null()
                        && !role.as_str().is_some_and(|value| {
                            crate::recording_identity::is_primary_performer_role(value)
                        })
                    {
                        return None;
                    }
                }
                names.push(name.to_owned());
            }
            _ => return None,
        }
    }
    Some(names)
}

fn validate_page_url(raw: &str, kind: &str) -> Result<Url, String> {
    let url = Url::parse(raw).map_err(|_| "Invalid Bandcamp track URL")?;
    let host = url.host_str().ok_or("Invalid Bandcamp track host")?;
    let artist_label = host.strip_suffix(".bandcamp.com").unwrap_or_default();
    let artist_host = !artist_label.is_empty()
        && !artist_label.contains('.')
        && host.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
                && !part.starts_with('-')
                && !part.ends_with('-')
        });
    let slug = url
        .path()
        .strip_prefix(&format!("/{kind}/"))
        .unwrap_or_default();
    if url.scheme() != "https"
        || !artist_host
        || has_explicit_port(raw)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || slug.is_empty()
        || slug.len() > 200
        || slug.contains('/')
        || !slug
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        return Err(
            "Use a public HTTPS artist Bandcamp track URL without query or fragment".into(),
        );
    }
    Ok(url)
}

pub(crate) fn validate_stream_url(raw: &str, track_id: &str) -> Result<Url, String> {
    let url = Url::parse(raw).map_err(|_| "Bandcamp did not provide a usable audio stream")?;
    let host = url.host_str().unwrap_or_default();
    let cdn_host = host
        .strip_prefix('t')
        .and_then(|rest| rest.strip_suffix(".bcbits.com"))
        .is_some_and(|number| {
            !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
        });
    let segments = url
        .path()
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>();
    let stream_token = segments.get(1).copied().unwrap_or_default();
    if url.scheme() != "https"
        || !cdn_host
        || has_explicit_port(raw)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_none_or(str::is_empty)
        || url.fragment().is_some()
        || segments.len() != 4
        || segments.first() != Some(&"stream")
        || stream_token.len() != 32
        || !stream_token.bytes().all(|byte| byte.is_ascii_hexdigit())
        || segments.get(2) != Some(&"mp3-128")
        || segments.get(3).copied() != Some(track_id)
    {
        return Err("Bandcamp returned an unsupported audio stream URL".into());
    }
    Ok(url)
}

fn parse_track_page(html: &str) -> Result<(String, String, String, f64, Url), String> {
    let data = crate::collection_sources::extract_tralbum_data(html)
        .ok_or("Bandcamp track page has no readable track data")?;
    let tracks = data
        .get("trackinfo")
        .and_then(Value::as_array)
        .filter(|rows| rows.len() == 1)
        .ok_or("Bandcamp page is not a single track")?;
    let track = &tracks[0];
    let current = data.get("current").unwrap_or(&Value::Null);
    if current.get("streaming").and_then(Value::as_i64) != Some(1)
        || current.get("type").and_then(Value::as_str) != Some("track")
    {
        return Err("Bandcamp track is not publicly streamable".into());
    }
    let track_id = track
        .get("track_id")
        .or_else(|| track.get("id"))
        .and_then(Value::as_u64)
        .filter(|id| *id > 0)
        .ok_or("Bandcamp track ID is missing")?
        .to_string();
    if current
        .get("id")
        .and_then(Value::as_u64)
        .map(|id| id.to_string())
        .as_deref()
        != Some(track_id.as_str())
    {
        return Err("Bandcamp track identity is inconsistent".into());
    }
    let title = track
        .get("title")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or("Bandcamp track title is missing")?
        .trim()
        .to_owned();
    let artist = data
        .get("artist")
        .and_then(Value::as_str)
        .or_else(|| data.get("artist_name").and_then(Value::as_str))
        .filter(|value| !value.trim().is_empty())
        .ok_or("Bandcamp track artist is missing")?
        .trim()
        .to_owned();
    let duration = track
        .get("duration")
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite() && *value > 0.0)
        .ok_or("Bandcamp track duration is missing")?;
    let stream = track
        .get("file")
        .and_then(Value::as_object)
        .and_then(|formats| formats.get("mp3-128"))
        .and_then(Value::as_str)
        .ok_or("Bandcamp track has no public MP3 stream")?;
    let stream = if stream.starts_with("//") {
        format!("https:{stream}")
    } else {
        stream.to_owned()
    };
    Ok((
        track_id.clone(),
        title,
        artist,
        duration,
        validate_stream_url(&stream, &track_id)?,
    ))
}

async fn wait_for_cancellation(mut cancel: watch::Receiver<bool>) {
    loop {
        if *cancel.borrow() {
            return;
        }
        if cancel.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

async fn bounded<T>(
    deadline: Instant,
    cancel: watch::Receiver<bool>,
    future: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::select! {
        result = tokio::time::timeout_at(deadline, future) => result.unwrap_or_else(|_| Err("Bandcamp audio resolution exceeded the playback deadline".into())),
        _ = wait_for_cancellation(cancel) => Err("Cancelled".into()),
    }
}

pub(crate) async fn resolve_track_page_audio(
    raw_url: &str,
    cancel: watch::Receiver<bool>,
    deadline: Instant,
) -> Result<TrackAudio, String> {
    if *cancel.borrow() {
        return Err("Cancelled".into());
    }
    if Instant::now() >= deadline {
        return Err("Bandcamp audio resolution exceeded the playback deadline".into());
    }
    let page = validate_track_page_url(raw_url)?;
    let (page, html) = bounded(
        deadline,
        cancel.clone(),
        crate::bandcamp_artist_http::fetch_public_track_html(page),
    )
    .await?;
    let (provider_id, title, artist, duration_seconds, stream_url) = parse_track_page(&html)?;
    let data = crate::collection_sources::extract_tralbum_data(&html).unwrap_or(Value::Null);
    let album_url = data["album_url"]
        .as_str()
        .and_then(|path| page.join(path).ok())
        .filter(|url| url.host_str() == page.host_str())
        .and_then(|url| validate_album_page_url(url.as_str()).ok());
    let album_id = data["current"]["album_id"].as_u64().filter(|id| *id > 0);
    let stream_addresses = bounded(
        deadline,
        cancel,
        crate::acquisition::public_addresses(&stream_url),
    )
    .await?;
    Ok(TrackAudio {
        page_metadata: crate::import_metadata::bandcamp_page(&data, &html, &page),
        provider_id,
        title,
        artist,
        album_url,
        album_id,
        band_id: page_band_id(&html),
        duration_seconds,
        stream_url,
        stream_addresses,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const REDACTED_TRACK_PAGE: &str = r#"<html><div data-tralbum="{&quot;artist&quot;:&quot;Ergo&quot;,&quot;current&quot;:{&quot;type&quot;:&quot;track&quot;,&quot;id&quot;:292222166,&quot;streaming&quot;:1},&quot;trackinfo&quot;:[{&quot;track_id&quot;:292222166,&quot;title&quot;:&quot;Sorrows Of The Moon (featuring Mary Halvorson)&quot;,&quot;duration&quot;:310.254,&quot;file&quot;:{&quot;mp3-128&quot;:&quot;https://t4.bcbits.com/stream/0123456789abcdef0123456789abcdef/mp3-128/292222166?token=FIXTURE_NOT_REAL&quot;}}]}"></div></html>"#;

    #[test]
    fn exact_public_bandcamp_track_url_is_required() {
        let valid = "https://cuneiformrecords.bandcamp.com/track/sorrows-of-the-moon-featuring-mary-halvorson-2";
        assert!(validate_track_page_url(valid).is_ok());
        for invalid in [
            "http://cuneiformrecords.bandcamp.com/track/song",
            "https://bandcamp.com/track/song",
            "https://cuneiformrecords.bandcamp.com/album/song",
            "https://cuneiformrecords.bandcamp.com/track/song?from=discover",
            "https://cuneiformrecords.bandcamp.com/track/song#player",
            "https://user:pass@cuneiformrecords.bandcamp.com/track/song",
            "https://cuneiformrecords.bandcamp.com:444/track/song",
            "https://cuneiformrecords.bandcamp.com:443/track/song",
            "https://x.y.bandcamp.com/track/song",
            "https://cuneiformrecords.bandcamp.com.evil.test/track/song",
        ] {
            assert!(validate_track_page_url(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn only_https_stream_paths_on_numbered_bcbits_hosts_are_allowed() {
        assert!(validate_stream_url("https://t4.bcbits.com/stream/0123456789abcdef0123456789abcdef/mp3-128/292222166?token=FIXTURE_NOT_REAL", "292222166").is_ok());
        assert!(validate_stream_url("https://t12.bcbits.com/stream/0123456789abcdef0123456789abcdef/mp3-128/292222166?token=FIXTURE_NOT_REAL", "292222166").is_ok());
        for invalid in [
            "http://t4.bcbits.com/stream/0123456789abcdef0123456789abcdef/mp3-128/292222166?token=x",
            "https://t4.bcbits.com.evil.test/stream/0123456789abcdef0123456789abcdef/mp3-128/292222166?token=x",
            "https://evil.test/stream/0123456789abcdef0123456789abcdef/mp3-128/292222166?token=x",
            "https://t4.bcbits.com/download/0123456789abcdef0123456789abcdef/mp3-128/292222166?token=x",
            "https://t4.bcbits.com/stream/not-a-stream/mp3-128/292222166?token=x",
            "https://t4.bcbits.com/stream/0123456789abcdef0123456789abcdef/mp3-128/292222166",
            "https://user@t4.bcbits.com/stream/0123456789abcdef0123456789abcdef/mp3-128/292222166?token=x",
            "https://t4.bcbits.com:444/stream/0123456789abcdef0123456789abcdef/mp3-128/292222166?token=x",
        ] {
            assert!(
                validate_stream_url(invalid, "292222166").is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn redacted_static_metadata_requires_full_track_identity_and_mp3_stream() {
        let (id, title, artist, duration, stream) = parse_track_page(REDACTED_TRACK_PAGE).unwrap();
        let fixture: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/playback/ergo-bandcamp-source.json"
        ))
        .unwrap();
        assert_eq!(id, fixture["providerTrackId"].as_u64().unwrap().to_string());
        assert_eq!(title, fixture["title"].as_str().unwrap());
        assert_eq!(artist, fixture["artist"].as_str().unwrap());
        assert!((duration - fixture["trackDurationSeconds"].as_f64().unwrap()).abs() < 0.001);
        assert_eq!(
            stream.host_str(),
            fixture["staticFormat"]["audioHost"].as_str()
        );
        assert!(stream.path().ends_with("/mp3-128/292222166"));
    }

    #[test]
    fn truncated_or_restricted_public_metadata_is_rejected() {
        let truncated = REDACTED_TRACK_PAGE.replace("310.254", "30.0");
        let (_, _, _, duration, _) = parse_track_page(&truncated).unwrap();
        assert_eq!(duration, 30.0);
        let no_stream =
            REDACTED_TRACK_PAGE.replace("&quot;streaming&quot;:1", "&quot;streaming&quot;:0");
        assert!(parse_track_page(&no_stream).is_err());
    }

    fn exact_source_fixture() -> (Track, Candidate, crate::acquisition::PreviewAudio) {
        let page = "https://lucassanttana.bandcamp.com/track/night-time-in-the-backyard";
        let track = Track {
            id: "bandcamp:2065435071".into(),
            provider: "bandcamp".into(),
            provider_id: "2065435071".into(),
            source_url: page.into(),
            artist: "Lucas Santtana".into(),
            title: "Night-time in the backyard".into(),
            duration_seconds: None,
            provenance: serde_json::json!({
                "playbackMode":"source",
                "explicitSourceLock":true,
            }),
            ..Track::default()
        };
        let candidate = Candidate {
            id: String::new(),
            provider: "bandcamp".into(),
            url: page.into(),
            title: track.title.clone(),
            source_metadata: Some(serde_json::json!({"provider":"wrong","artist":"wrong"})),
            ..Candidate::default()
        };
        let audio = crate::acquisition::PreviewAudio {
            url: "https://t4.bcbits.com/stream/0123456789abcdef0123456789abcdef/mp3-128/2065435071?token=fixture".into(),
            mime_type: "audio/mpeg".into(),
            codec: Some("mp3".into()),
            bitrate_kbps: Some(128.0),
            duration_seconds: Some(197.76),
            selected_format_id: Some("mp3-128".into()),
            selected_format_has_video: false,
            source_metadata: Some(serde_json::json!({
                "provider":"bandcamp",
                "track":"Night-time in the backyard",
                "artist":"Lucas Santtana",
            })),
            resolved_title: Some("Lucas Santtana - Night-time in the backyard".into()),
            resolved_provider_id: Some("2065435071".into()),
            chapters: Some(vec![]),
            expected_content_length: Some(1000000),
            provider_session: None,
            headers: vec![],
        };
        (track, candidate, audio)
    }

    #[test]
    fn artist_release_exact_source_requires_fresh_membership_and_runtime() {
        let (mut track, mut candidate, mut audio) = exact_source_fixture();
        candidate.id = track.id.clone();
        track.duration_seconds = Some(197.75);
        track.provenance = serde_json::json!({
            "bandcampArtistRelease": {
                "bandId": "123",
                "kind": "album",
                "releaseId": "456",
                "releaseUrl": "https://lucassanttana.bandcamp.com/album/record",
                "trackId": "2065435071"
            }
        });
        let metadata = audio.source_metadata.as_mut().unwrap();
        metadata["bandId"] = 123.into();
        metadata["albumId"] = 456.into();
        metadata["albumUrl"] = "https://lucassanttana.bandcamp.com/album/record".into();
        assert!(!is_exact_direct_source_request(&track, &candidate));
        assert!(exact_direct_source_identity_matches(
            &track, &candidate, &audio
        ));

        for (field, wrong) in [
            ("bandId", serde_json::json!(124)),
            ("albumId", serde_json::json!(457)),
            (
                "albumUrl",
                serde_json::json!("https://other.bandcamp.com/album/record"),
            ),
        ] {
            let mut mismatched = audio.clone();
            mismatched.source_metadata.as_mut().unwrap()[field] = wrong;
            assert!(!exact_direct_source_identity_matches(
                &track,
                &candidate,
                &mismatched
            ));
        }
        audio.source_metadata.as_mut().unwrap()["albumUrl"] =
            "https://lucassanttana.bandcamp.com/album/renamed-record".into();
        audio.duration_seconds = Some(198.75);
        assert!(exact_direct_source_identity_matches(
            &track, &candidate, &audio
        ));
        audio.duration_seconds = Some(198.76);
        assert!(!exact_direct_source_identity_matches(
            &track, &candidate, &audio
        ));
    }

    #[test]
    fn artist_release_single_requires_same_track_and_band() {
        let (mut track, mut candidate, mut audio) = exact_source_fixture();
        candidate.id = track.id.clone();
        track.duration_seconds = Some(197.75);
        track.provenance = serde_json::json!({
            "bandcampArtistRelease": {
                "bandId": "123",
                "kind": "track",
                "releaseId": track.provider_id,
                "releaseUrl": track.source_url,
                "trackId": track.provider_id
            }
        });
        audio.source_metadata.as_mut().unwrap()["bandId"] = 123.into();
        assert!(exact_direct_source_identity_matches(
            &track, &candidate, &audio
        ));
        track.provenance["bandcampArtistRelease"]["releaseId"] = "2065435072".into();
        assert!(!exact_direct_source_identity_matches(
            &track, &candidate, &audio
        ));
    }

    #[test]
    fn exact_direct_source_proof_requires_fresh_bound_provider_identity() {
        let (track, mut candidate, audio) = exact_source_fixture();
        assert!(is_exact_direct_source_request(&track, &candidate));
        candidate.id = track.id.clone();
        assert!(exact_direct_source_identity_matches(
            &track, &candidate, &audio
        ));

        let mut wrong_audio = audio.clone();
        wrong_audio.resolved_provider_id = Some("2065435072".into());
        assert!(!exact_direct_source_identity_matches(
            &track,
            &candidate,
            &wrong_audio
        ));
        wrong_audio = audio.clone();
        wrong_audio.source_metadata.as_mut().unwrap()["artist"] = serde_json::json!("Other");
        assert!(!exact_direct_source_identity_matches(
            &track,
            &candidate,
            &wrong_audio
        ));
        wrong_audio = audio.clone();
        wrong_audio.source_metadata.as_mut().unwrap()["track"] = serde_json::json!("Other");
        assert!(!exact_direct_source_identity_matches(
            &track,
            &candidate,
            &wrong_audio
        ));
        wrong_audio = audio.clone();
        wrong_audio.duration_seconds = Some(f64::INFINITY);
        assert!(!exact_direct_source_identity_matches(
            &track,
            &candidate,
            &wrong_audio
        ));

        let mut wrong_track = track.clone();
        wrong_track.provider_id = "2065435072".into();
        assert!(!is_exact_direct_source_request(&wrong_track, &candidate));
        wrong_track = track.clone();
        wrong_track.source_url =
            "https://other.bandcamp.com/track/night-time-in-the-backyard".into();
        assert!(!is_exact_direct_source_request(&wrong_track, &candidate));
        wrong_track = track.clone();
        wrong_track.version = Some("Live".into());
        assert!(!is_exact_direct_source_request(&wrong_track, &candidate));
        wrong_track = track.clone();
        wrong_track.isrc = Some("BRL6M0900003".into());
        assert!(!is_exact_direct_source_request(&wrong_track, &candidate));
        wrong_track = track.clone();
        wrong_track.provenance["recordingContext"] = serde_json::json!({"isrc":"BRL6M0900003"});
        assert!(!is_exact_direct_source_request(&wrong_track, &candidate));
        wrong_track = track.clone();
        wrong_track.provenance["manualFields"] = serde_json::json!({"artist":true});
        assert!(!is_exact_direct_source_request(&wrong_track, &candidate));
    }

    #[test]
    fn exact_direct_source_allows_only_a_matching_single_primary_credit() {
        let (mut track, mut candidate, audio) = exact_source_fixture();
        candidate.id = track.id.clone();
        track.provenance["artistCredits"] = serde_json::json!([
            {"name":"Lucas Santtana","role":"primary artist"}
        ]);
        assert!(exact_direct_source_identity_matches(
            &track, &candidate, &audio
        ));

        track.provenance["artistCredits"] = serde_json::json!([
            {"name":"Lucas Santtana","role":"primary artist"},
            {"name":"Different Artist","role":"guest"}
        ]);
        assert!(!is_exact_direct_source_request(&track, &candidate));
        track.provenance["artistCredits"] = serde_json::json!([
            {"name":"Other Artist","role":"primary artist"}
        ]);
        assert!(!exact_direct_source_identity_matches(
            &track, &candidate, &audio
        ));
        track.provenance["artistCredits"] = serde_json::json!([{"name":7,"role":"main"}]);
        assert!(!is_exact_direct_source_request(&track, &candidate));
    }

    #[tokio::test]
    async fn page_resolution_stops_when_cancelled_or_deadline_has_elapsed() {
        let (tx, cancel) = watch::channel(true);
        let result = resolve_track_page_audio(
            "https://cuneiformrecords.bandcamp.com/track/song",
            cancel,
            Instant::now() + Duration::from_secs(20),
        )
        .await;
        assert_eq!(result.unwrap_err(), "Cancelled");
        drop(tx);
        let (_tx, cancel) = watch::channel(false);
        let result = resolve_track_page_audio(
            "https://cuneiformrecords.bandcamp.com/track/song",
            cancel,
            Instant::now() - Duration::from_secs(1),
        )
        .await;
        assert!(result.unwrap_err().contains("deadline"));
    }
}
