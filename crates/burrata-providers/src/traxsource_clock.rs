//! Eligibility check for a malformed Traxsource clock capture; shared by the
//! catalog duration proof and the app's Traxsource duration proof.

use burrata_core::{
    models::Track,
    recording_identity::{canonical_version_key, parse_recording_text, title_search_fold},
};
use std::collections::HashSet;

pub fn malformed_clock(track: &Track) -> Option<&str> {
    if track.provider != "traxsource"
        || track.id != format!("traxsource:{}", track.provider_id)
        || track.provider_id.is_empty()
        || !track.provider_id.bytes().all(|byte| byte.is_ascii_digit())
        || track.provenance["sourceKind"] != "chart"
        || track.local_path.is_some()
        || track.asset_id.is_some()
        || track.playback_range.is_some()
        || track.provenance["chapters"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty())
        || [
            "title",
            "artist",
            "artistCredits",
            "version",
            "durationSeconds",
            "album",
            "label",
            "releaseDate",
            "isrc",
        ]
        .iter()
        .any(|field| track.provenance["manualFields"][field] == true)
    {
        return None;
    }
    let url = url::Url::parse(&track.source_url).ok()?;
    let mut segments = url.path_segments()?;
    if url.scheme() != "https"
        || url.host_str() != Some("www.traxsource.com")
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || segments.next() != Some("track")
        || segments.next() != Some(track.provider_id.as_str())
    {
        return None;
    }
    let version = track.version.as_deref()?;
    let clock = version.trim().strip_prefix('(')?.strip_suffix(')')?;
    let (minutes, seconds) = clock.split_once(':')?;
    if minutes.is_empty()
        || minutes.len() > 2
        || seconds.len() != 2
        || !minutes
            .bytes()
            .chain(seconds.bytes())
            .all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let minutes = minutes.parse::<u32>().ok()?;
    let seconds = seconds.parse::<u32>().ok()?;
    let stored = track.duration_seconds;
    // Older captures converted an invalid clock arithmetically; current
    // companions retain the original clock but leave duration unknown.
    if seconds < 60
        || stored.is_some_and(|seconds_value| {
            !seconds_value.is_finite()
                || (seconds_value - f64::from(minutes * 60 + seconds)).abs() >= 0.5
        })
    {
        return None;
    }
    let (_, edition) = recording_key(&track.title, None)?;
    if !edition.ends_with(" remix") {
        return None;
    }
    let captured = track.provenance["rawCaptures"]
        .as_array()?
        .iter()
        .any(|row| {
            row["providerId"].as_str() == Some(track.provider_id.as_str())
                && row["sourceUrl"].as_str() == Some(track.source_url.as_str())
                && row["title"].as_str() == Some(track.title.as_str())
                && row["artist"].as_str() == Some(track.artist.as_str())
                && row["version"].as_str() == Some(version)
                && row.get("durationSeconds").is_some_and(|raw| match stored {
                    Some(seconds) => raw.as_f64() == Some(seconds),
                    None => raw.is_null(),
                })
                && row["artistCredits"] == track.provenance["artistCredits"]
        });
    captured.then_some(clock)
}

pub fn is_eligible(track: &Track) -> bool {
    malformed_clock(track).is_some()
}

pub fn recording_key(title: &str, version: Option<&str>) -> Option<(String, String)> {
    let title = parse_recording_text(title);
    if title.parsing_incomplete {
        return None;
    }
    let mut versions: HashSet<String> = title
        .semantic_versions()
        .map(canonical_version_key)
        .collect();
    if let Some(version) = version.filter(|value| !value.trim().is_empty()) {
        versions.insert(canonical_version_key(version));
    }
    if versions.len() > 1 {
        return None;
    }
    let title = title_search_fold(&title.normalized_title_key?);
    let version = versions
        .into_iter()
        .next()
        .filter(|name| name != "original mix" && name != "original version")
        .unwrap_or_default();
    (!title.is_empty()).then_some((title, version))
}
