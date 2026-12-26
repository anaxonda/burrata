//! Parsing of explicit public audio URLs found in imported playlists.

use crate::models::{Candidate, Track};
use sha2::{Digest, Sha256};

/// Attach an explicit but unverified player candidate only for supported public audio hosts.
/// The original M3U URI remains in `source_url`; `candidateUrl` is normalized for playback.
pub fn attach_playlist_audio_candidate(track: &mut Track, raw: &str) -> bool {
    let raw = raw.trim();
    let source = raw.strip_prefix("ytdl://").unwrap_or(raw);
    let Ok(parsed) = url::Url::parse(source) else {
        return false;
    };
    let provider = if crate::acquisition::validate_source_url(source, "youtube").is_ok() {
        "youtube"
    } else if crate::acquisition::validate_source_url(source, "soundcloud").is_ok() {
        "soundcloud"
    } else {
        return false;
    };
    let (id, candidate_url) = if provider == "youtube" {
        let path_parts = parsed
            .path_segments()
            .map(|parts| parts.collect::<Vec<_>>())
            .unwrap_or_default();
        let video_id = if parsed.host_str() == Some("youtu.be") {
            path_parts.first().map(|value| (*value).to_owned())
        } else if parsed.path() == "/watch" {
            parsed
                .query_pairs()
                .find(|(key, _)| key == "v")
                .map(|(_, value)| value.into_owned())
        } else if matches!(
            path_parts.first().copied(),
            Some("shorts" | "embed" | "live")
        ) {
            path_parts.get(1).map(|value| (*value).to_owned())
        } else {
            None
        };
        let Some(video_id) = video_id.filter(|id| {
            id.len() == 11
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        }) else {
            return false;
        };
        (
            format!("youtube:{video_id}"),
            format!("https://www.youtube.com/watch?v={video_id}"),
        )
    } else {
        if parsed.path().trim_matches('/').is_empty() {
            return false;
        }
        let mut normalized = parsed.clone();
        normalized.set_query(None);
        normalized.set_fragment(None);
        let candidate_url = normalized.to_string();
        (format!("soundcloud:{candidate_url}"), candidate_url)
    };
    let candidate = Candidate {
        id,
        provider: provider.to_owned(),
        url: candidate_url.clone(),
        title: if track.title.trim().is_empty() || track.title == raw {
            format!("Imported {provider} playlist source")
        } else {
            track.title.clone()
        },
        duration_seconds: track.duration_seconds,
        formats: Vec::new(),
        permission: "unknown".into(),
        confidence: "low".into(),
        score: 0.0,
        reasons: vec![
            "Explicit playlist URL; recording identity and permission are unverified".into(),
        ],
        official: false,
        ..Candidate::default()
    };
    if !track.provenance.is_object() {
        track.provenance = serde_json::json!({});
    }
    track.provenance["sourceKind"] = serde_json::json!("audioSearch");
    if track.provenance["playlistComment"].is_null() {
        track.provenance["identity"] = serde_json::json!("unverified playlist audio source");
    }
    track.provenance["audioCandidate"] =
        serde_json::to_value(candidate).unwrap_or(serde_json::Value::Null);
    track.provenance["candidateUrl"] = serde_json::json!(candidate_url);
    true
}

pub fn is_uri_entry(entry: &str) -> bool {
    url::Url::parse(entry)
        .ok()
        .is_some_and(|url| url.scheme() != "file")
}

pub fn unverified_url_track(entry: &str) -> Option<Track> {
    if !is_uri_entry(entry) || burrata_core::portable_playlist::is_placeholder_link(entry) {
        return None;
    }
    let hash = format!("{:x}", Sha256::digest(entry.as_bytes()));
    Some(Track {
        id: format!("import:{hash}"),
        provider: "import".into(),
        provider_id: hash,
        source_url: entry.into(),
        artist: "Unknown artist".into(),
        title: entry.into(),
        provenance: serde_json::json!({"identity":"unverified playlist URL", "importFormat":"m3u-url", "playlistEntry":entry}),
        ..Track::default()
    })
}
