//! Pure track-identity fingerprints shared by the store and the app.

use crate::match_policy::FlexibleMatchingOptions;
use crate::models::Track;
use crate::recording_match::MatchLevel;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub fn request_fingerprint_with_options(
    track: &Track,
    level: MatchLevel,
    options: FlexibleMatchingOptions,
) -> String {
    let identity = json!({
        "id": track.id,
        "provider": track.provider,
        "providerId": track.provider_id,
        "sourceUrl": track.source_url,
        "title": track.title,
        "artist": track.artist,
        "album": track.album,
        "albumArtist": track.album_artist,
        "version": track.version,
        "duration": track.duration_seconds,
        "isrc": track.isrc,
        "artistCredits": track.provenance.get("artistCredits").cloned().unwrap_or(Value::Null),
        "artistCreditIds": track.provenance.get("artistCreditIds").cloned().unwrap_or(Value::Null),
        "recordingIdentity": track.provenance.get("identity").cloned().unwrap_or(Value::Null),
        "level": level,
        "flexibleOptions": options,
        "evaluator": crate::recording_match::EVALUATOR_VERSION,
    });
    format!("{:x}", Sha256::digest(identity.to_string().as_bytes()))
}

pub fn request_fingerprint(track: &Track, level: MatchLevel) -> String {
    request_fingerprint_with_options(track, level, Default::default())
}

pub fn recording_identity_fingerprint(track: &Track) -> Option<String> {
    if track.provenance["aiMatched"] == true {
        return None;
    }
    let normalize = |value: Option<&str>| {
        value
            .unwrap_or_default()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    let duration_ms = track
        .duration_seconds
        .filter(|value| value.is_finite() && *value > 0.0)
        .map(|value| (value * 1000.0).round() as i64);
    let range = track.playback_range.as_ref().map(|range| {
        json!({
            "parentTrackId": range.parent_track_id,
            "chapterId": range.chapter_id,
            "startMs": (range.start_time * 1000.0).round() as i64,
            "endMs": (range.end_time * 1000.0).round() as i64,
        })
    });
    let identity = json!({
        "title": normalize(Some(&track.title)),
        "artist": normalize(Some(&track.artist)),
        "albumArtist": normalize(track.album_artist.as_deref()),
        "version": normalize(track.version.as_deref()),
        "durationMs": duration_ms,
        "isrc": track.isrc.as_deref().map(|value| value.chars().filter(|ch| !ch.is_whitespace()).collect::<String>().to_ascii_uppercase()),
        "playbackRange": range,
    });
    let bytes = serde_json::to_vec(&identity).ok()?;
    Some(format!("{:x}", Sha256::digest(bytes)))
}
