//! Pure validation of a browser capture snapshot into a chart: provider URL
//! allow-listing, canonical provider ids and track construction.

use crate::import_metadata;
use burrata_core::browser_import::{snapshot_warnings, BrowserEntry, BrowserSnapshot};
use burrata_core::models::{Chart, Track};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

pub fn public_soundcloud_track_url(url: &url::Url) -> bool {
    let parts: Vec<_> = url
        .path_segments()
        .map(|p| p.filter(|s| !s.is_empty()).collect())
        .unwrap_or_default();
    let reserved = [
        "sets",
        "you",
        "discover",
        "search",
        "stream",
        "upload",
        "stations",
        "groups",
        "tags",
        "popular",
        "charts",
        "pages",
        "users",
        "tracks",
        "playlists",
        "services",
        "stories",
    ];
    parts.len() == 2
        && parts.iter().all(|part| {
            !part.is_empty()
                && part.len() <= 100
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
        })
        && parts
            .iter()
            .all(|part| !reserved.contains(&part.to_ascii_lowercase().as_str()))
}

pub fn provider_url(value: &str, provider: &str) -> Result<url::Url, String> {
    let mut u = url::Url::parse(value).map_err(|_| "Invalid provider URL")?;
    let hosts: &[&str] = match provider {
        "beatport" => &["beatport.com", "www.beatport.com"],
        "traxsource" => &["traxsource.com", "www.traxsource.com"],
        "spotify" => &["open.spotify.com"],
        "youtube" => &["music.youtube.com", "www.youtube.com", "youtube.com"],
        "shazam" => &["shazam.com", "www.shazam.com"],
        "lastfm" => &["last.fm", "www.last.fm"],
        "soundcloud" => &["soundcloud.com", "www.soundcloud.com"],
        "bandcamp" => &["bandcamp.com"],
        _ => return Err("Unsupported browser provider".into()),
    };
    if u.scheme() != "https"
        || !(hosts.contains(&u.host_str().unwrap_or(""))
            || (provider == "bandcamp"
                && u.host_str()
                    .is_some_and(|host| host.ends_with(".bandcamp.com"))))
        || !u.username().is_empty()
        || u.password().is_some()
        || u.port().is_some_and(|p| p != 443)
    {
        return Err("Provider URL must use its exact HTTPS host".into());
    }
    if provider == "spotify" {
        if let Some(path) = spotify_unlocalized_path(u.path()) {
            u.set_path(&path);
        }
    }
    if provider == "soundcloud"
        && [
            "s_token",
            "secret_token",
            "access_token",
            "oauth_token",
            "token",
        ]
        .iter()
        .any(|key| {
            u.query_pairs()
                .any(|(query_key, _)| query_key.eq_ignore_ascii_case(key))
        })
    {
        return Err("Private SoundCloud track URLs are not supported".into());
    }
    if provider == "soundcloud" && !public_soundcloud_track_url(&u) {
        return Err("Only public SoundCloud single-track URLs are supported".into());
    }
    u.set_fragment(None);
    let preserved = if provider == "lastfm" {
        let mut pairs = u
            .query_pairs()
            .filter(|(key, _)| {
                [
                    "period",
                    "date_preset",
                    "from",
                    "to",
                    "date_from",
                    "date_to",
                ]
                .contains(&key.as_ref())
            })
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect::<Vec<_>>();
        pairs.sort();
        pairs
    } else if provider == "bandcamp" && u.path().starts_with("/discover/") {
        u.query_pairs()
            .filter(|(key, value)| {
                key == "sort" && matches!(value.as_ref(), "top" | "new" | "rec" | "date")
            })
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect::<Vec<_>>()
    } else if provider == "youtube" {
        u.query_pairs()
            .filter(|(key, _)| matches!(key.as_ref(), "list" | "v"))
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect::<Vec<_>>()
    } else {
        vec![]
    };
    u.set_query(None);
    if !preserved.is_empty() {
        u.query_pairs_mut().extend_pairs(preserved);
    }
    Ok(u)
}
pub fn spotify_unlocalized_path(path: &str) -> Option<String> {
    let (locale, rest) = path.strip_prefix("/intl-")?.split_once('/')?;
    let valid_locale = if let Some((language, region)) = locale.split_once('-') {
        language.len() == 2
            && region.len() == 2
            && language.bytes().all(|b| b.is_ascii_alphabetic())
            && region.bytes().all(|b| b.is_ascii_alphabetic())
    } else {
        locale.len() == 2 && locale.bytes().all(|b| b.is_ascii_alphabetic())
    };
    valid_locale.then(|| format!("/{rest}"))
}
pub fn canonical_id(provider: &str, u: Option<&url::Url>, id: Option<&str>) -> Option<String> {
    let parts: Vec<_> = u
        .map(|u| {
            u.path_segments()
                .map(|p| p.filter(|s| !s.is_empty()).collect())
                .unwrap_or_default()
        })
        .unwrap_or_default();
    if matches!(provider, "lastfm" | "bandcamp" | "soundcloud") {
        let valid = u.filter(|url| {
            if provider == "bandcamp" {
                url.path().starts_with("/track/")
            } else if provider == "soundcloud" {
                public_soundcloud_track_url(url)
            } else {
                url.path().starts_with("/music/") && url.path().contains("/_/")
            }
        })?;
        return Some(format!("{:x}", Sha256::digest(valid.as_str().as_bytes())));
    }
    let youtube_url_id = if provider == "youtube" {
        u.and_then(|url| {
            url.query_pairs()
                .find(|(key, _)| key == "v")
                .map(|(_, value)| value.into_owned())
        })
    } else {
        None
    };
    let from_url = match provider {
        "beatport" if parts.first() == Some(&"track") => parts.last().copied(),
        "traxsource" if parts.first() == Some(&"track") => parts.get(1).copied(),
        "shazam" if parts.first() == Some(&"song") => parts.get(1).copied(),
        "spotify" => parts
            .iter()
            .position(|p| *p == "track")
            .and_then(|i| parts.get(i + 1).copied()),
        "youtube" => youtube_url_id.as_deref(),
        "soundcloud" => None,
        _ => None,
    };
    let valid = |s: &str| match provider {
        "spotify" => s.len() == 22 && s.bytes().all(|b| b.is_ascii_alphanumeric()),
        "youtube" => {
            !s.is_empty()
                && s.len() <= 128
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        }
        _ => !s.is_empty() && s.len() < 32 && s.bytes().all(|b| b.is_ascii_digit()),
    };
    // URL and explicit ID must agree. A DOM-only ID still needs its provider's syntax.
    match (from_url.filter(|s| valid(s)), id.filter(|s| valid(s))) {
        (Some(a), Some(b)) if a != b => None,
        (Some(a), _) => Some(a.into()),
        (None, Some(b)) if u.is_none() => Some(b.into()),
        _ => None,
    }
}
pub fn provider_from_url(value: &str) -> Result<&'static str, String> {
    let parsed = url::Url::parse(value).map_err(|_| "Invalid source URL")?;
    let provider = match parsed.host_str() {
        Some("beatport.com" | "www.beatport.com") => "beatport",
        Some("traxsource.com" | "www.traxsource.com") => "traxsource",
        Some("open.spotify.com") => "spotify",
        Some("music.youtube.com" | "www.youtube.com" | "youtube.com") => "youtube",
        Some("shazam.com" | "www.shazam.com") => "shazam",
        Some("last.fm" | "www.last.fm") => "lastfm",
        Some("soundcloud.com" | "www.soundcloud.com") => "soundcloud",
        Some(host) if host == "bandcamp.com" || host.ends_with(".bandcamp.com") => "bandcamp",
        _ => return Err("Unsupported collection source URL".into()),
    };
    provider_url(value, provider)?;
    Ok(provider)
}

pub fn validate_snapshot(s: &BrowserSnapshot) -> Result<Chart, String> {
    if s.schema_version != 1 {
        return Err("Unsupported browser snapshot version".into());
    }
    if !matches!(
        s.kind.as_str(),
        "chart" | "playlist" | "album" | "collection"
    ) || (s.provider == "spotify" && !matches!(s.kind.as_str(), "playlist" | "album"))
        || (s.kind == "collection" && s.provider != "bandcamp")
    {
        return Err("Invalid snapshot kind".into());
    }
    let source = provider_url(&s.source_url, &s.provider)?;
    if s.failed_sources.len() > 20 || s.album_urls.len() > 20 {
        return Err("Album import receipts are limited to 20 pages".into());
    }
    for raw in s.failed_sources.iter().chain(&s.album_urls) {
        let page = provider_url(raw, &s.provider)?;
        if s.provider != "bandcamp" || !page.path().starts_with("/album/") {
            return Err("Failed sources must be Bandcamp album pages".into());
        }
    }
    if s.provider == "spotify" {
        let valid_path = ["playlist", "album"].iter().any(|kind| {
            source
                .path()
                .strip_prefix(&format!("/{kind}/"))
                .is_some_and(|id| !id.is_empty() && !id.contains('/'))
        });
        if !valid_path
            || (s.kind == "playlist" && !source.path().starts_with("/playlist/"))
            || (s.kind == "album" && !source.path().starts_with("/album/"))
        {
            return Err("Spotify snapshot kind must match a playlist or album URL".into());
        }
    }
    if s.title.trim().is_empty() || s.title.len() > 1000 {
        return Err("Snapshot title is required and limited to 1,000 characters".into());
    }
    if s.raw_page_title
        .as_ref()
        .is_some_and(|title| title.len() > 1000)
    {
        return Err("Raw page title is limited to 1,000 characters".into());
    }
    chrono::DateTime::parse_from_rfc3339(&s.captured_at)
        .map_err(|_| "Invalid capture timestamp")?;
    let verified_empty_playlist =
        s.kind == "playlist" && s.complete && s.expected_total == Some(0) && s.entries.is_empty();
    if (!verified_empty_playlist && s.entries.is_empty()) || s.entries.len() > 10000 {
        return Err("Capture must contain 1–10,000 entries or be a complete playlist reporting zero entries".into());
    }
    let mut tracks: Vec<Track> = Vec::new();
    let mut indices = HashMap::new();
    let mut entries: Vec<_> = s.entries.iter().collect();
    entries.sort_by_key(|entry| entry.position);
    let mut positions = HashSet::new();
    for e in entries {
        import_metadata::validate(&e.metadata)?;
        if !positions.insert(e.position) {
            return Err(format!(
                "Two captured rows reported position {}. Nothing was saved. Reload the source page and try again.",
                e.position
            ));
        }
        if e.position == 0
            || e.rank == Some(0)
            || (e.artist.trim().is_empty() && s.provider != "youtube")
            || e.title.trim().is_empty()
        {
            return Err("Entries require artist, title and positive positions/ranks".into());
        }
        if e.artist.len() > 2000 || e.title.len() > 2000 {
            return Err("Entry text is too long".into());
        }
        for value in [e.bpm, e.duration_seconds].into_iter().flatten() {
            if !value.is_finite() || value <= 0.0 {
                return Err("BPM and duration must be finite and positive".into());
            }
        }
        let entry_url = e
            .source_url
            .as_deref()
            .filter(|v| !v.is_empty())
            .map(|v| provider_url(v, &s.provider))
            .transpose()?;
        if let Some(image) = &e.artwork_url {
            let u = url::Url::parse(image).map_err(|_| "Invalid artwork URL")?;
            if u.scheme() != "https"
                || !u.username().is_empty()
                || u.password().is_some()
                || u.host_str().is_none()
            {
                return Err("Artwork must use HTTPS".into());
            }
        }
        let verified_id = canonical_id(&s.provider, entry_url.as_ref(), e.provider_id.as_deref());
        let fallback = format!(
            "{:x}",
            Sha256::digest(
                format!(
                    "{}\n{}\n{}",
                    e.artist.trim().to_lowercase(),
                    e.title.trim().to_lowercase(),
                    e.version.as_deref().unwrap_or("").trim().to_lowercase()
                )
                .as_bytes()
            )
        );
        let (provider, provider_id, id) = if let Some(id) = verified_id {
            (
                s.provider.clone(),
                id.clone(),
                format!("{}:{id}", s.provider),
            )
        } else {
            (
                "import".into(),
                fallback.clone(),
                format!("import:{fallback}"),
            )
        };
        if let Some(&index) = indices.get(&id) {
            let t: &mut Track = &mut tracks[index];
            t.provenance["occurrencePositions"]
                .as_array_mut()
                .unwrap()
                .push(json!(e.position));
            t.provenance["rawCaptures"]
                .as_array_mut()
                .unwrap()
                .push(json!(e));
            continue;
        }
        indices.insert(id.clone(), tracks.len());
        let canonical_source = if provider == "spotify" {
            format!("https://open.spotify.com/track/{provider_id}")
        } else if provider == "youtube" {
            format!("https://music.youtube.com/watch?v={provider_id}")
        } else {
            entry_url.map(|u| u.to_string()).unwrap_or_default()
        };
        let artist_credits = validated_browser_artist_credits(e);
        let artist = if s.provider == "youtube" {
            // Older companions may place the video uploader in `artist` and
            // omit channelName entirely. Only an explicit structured credit
            // can establish an artist for a YouTube browser capture.
            artist_credits
                .as_ref()
                .into_iter()
                .flatten()
                .filter(|credit| {
                    burrata_core::recording_identity::is_performer_credit_role(
                        credit["role"].as_str().unwrap_or_default(),
                    )
                })
                .filter_map(|credit| credit["name"].as_str())
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            e.artist.trim().to_owned()
        };
        tracks.push(Track { id, provider, provider_id, source_url: canonical_source, artist, title:e.title.trim().into(), version:e.version.clone(), album:e.album.clone(), label:e.label.clone(), genre:e.genre.clone(), duration_seconds:e.duration_seconds, bpm:e.bpm, key:e.key.clone(), release_date:e.release_date.clone(), artwork_url:e.artwork_url.clone(), isrc:e.isrc.clone(), catalog_number:e.catalog_number.clone(), album_artist:e.metadata["albumArtist"].as_str().map(str::to_owned), track_number:e.metadata["trackNumber"].as_u64().map(|n|n as u32), disc_number:e.metadata["discNumber"].as_u64().map(|n|n as u32), remixers:e.metadata["remixers"].as_array().map(|v|v.iter().filter_map(|v|v.as_str().map(str::to_owned)).collect()), rank:if s.kind == "chart" { e.rank } else { None }, provenance:json!({"sourceKind":s.kind,"browserImport":true,"captureProvider":s.provider,"sourceUrl":source.as_str(),"rawPageTitle":s.raw_page_title,"position":e.position,"playlistPosition":if matches!(s.kind.as_str(),"playlist"|"collection") {Some(e.position)} else {None},"albumPosition":if s.kind=="album" {Some(e.position)} else {None},"occurrencePositions":[e.position],"rawCaptures":[e],"capturedAt":s.captured_at,"identity":"unverified browser capture","artistCredits":artist_credits,"importMetadata":e.metadata,"fieldSources":import_metadata::field_sources(e,&s.provider,&s.captured_at,source.as_str()),"sourceContext":import_metadata::source_context(&s.provider,&source.to_string(),&s.kind,&s.captured_at),"playbackMode":if s.provider=="youtube" {"source"} else {"lookup"}}), ..Track::default() });
    }
    let mut chart = Chart {
        id: uuid::Uuid::new_v4().to_string(),
        provider: s.provider.clone(),
        title: s.title.trim().into(),
        source_url: source.to_string(),
        fetched_at: s.captured_at.clone(),
        tracks,
        stale: false,
        warning: None,
    };
    let warnings = snapshot_warnings(s, &chart);
    if !warnings.is_empty() {
        chart.warning = Some(warnings.join("; "));
    }
    Ok(chart)
}

/// Empty or malformed optional credit payloads stay unknown. Even a valid
/// ordered list from rendered browser links is not a closed-world assertion.
pub fn validated_browser_artist_credits(entry: &BrowserEntry) -> Option<Vec<Value>> {
    let credits = entry.artist_credits.as_ref()?;
    if credits.is_empty() || credits.len() > 32 {
        return None;
    }
    let mut validated = Vec::with_capacity(credits.len());
    for credit in credits {
        let name = credit.name.trim();
        if name.is_empty()
            || name.len() > 512
            || name.chars().any(char::is_control)
            || credit.role.as_deref().is_some_and(|value| {
                value.is_empty() || value.len() > 64 || value.chars().any(char::is_control)
            })
            || credit.provider_id.as_deref().is_some_and(|value| {
                value.is_empty() || value.len() > 128 || value.chars().any(char::is_control)
            })
            || credit
                .join_phrase
                .as_deref()
                .is_some_and(|value| value.len() > 64 || value.chars().any(char::is_control))
            || credit.provenance.as_deref().is_some_and(|value| {
                value.is_empty() || value.len() > 128 || value.chars().any(char::is_control)
            })
        {
            return None;
        }
        validated.push(json!({
            "name": name,
            "role": credit.role.as_deref().unwrap_or("artist"),
            "providerId": credit.provider_id,
            "joinPhrase": credit.join_phrase,
            "provenance": credit.provenance.as_deref().unwrap_or("browserRenderedArtistLink")
        }));
    }
    Some(validated)
}
