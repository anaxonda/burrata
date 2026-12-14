//! Argument parsing shared by every command handler (moved verbatim from the
//! app's automation module; messages and codes are part of the tool contract).
use crate::CommandError;
use burrata_providers::artists::{ArtistRef, ArtistReleaseRef};
use serde_json::Value;

/// Default page ceiling for list tools.
pub const MAX_PAGE: usize = 100;

pub fn require_no_arguments(arguments: &Value, tool_name: &str) -> Result<(), CommandError> {
    if arguments
        .as_object()
        .is_some_and(|object| object.is_empty())
    {
        Ok(())
    } else {
        Err(CommandError::invalid_argument(format!(
            "{tool_name} takes no arguments"
        )))
    }
}

pub fn str_arg(a: &Value, k: &str, max: usize) -> Result<String, CommandError> {
    let s = a
        .get(k)
        .and_then(Value::as_str)
        .ok_or_else(|| CommandError::invalid_argument(format!("{k} is required")))?
        .trim();
    if s.is_empty() || s.chars().count() > max {
        return Err(CommandError::invalid_argument(format!(
            "{k} must contain 1–{max} characters"
        )));
    }
    Ok(s.to_owned())
}

pub fn optional_u32_arg(a: &Value, k: &str) -> Result<Option<u32>, CommandError> {
    a.get(k)
        .map(|value| {
            value
                .as_u64()
                .and_then(|number| u32::try_from(number).ok())
                .ok_or_else(|| {
                    CommandError::invalid_argument(format!(
                        "{k} must be a non-negative 32-bit integer"
                    ))
                })
        })
        .transpose()
}

pub fn optional_str_arg(a: &Value, k: &str, max: usize) -> Result<Option<String>, CommandError> {
    let Some(value) = a.get(k).filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let value = value
        .as_str()
        .ok_or_else(|| CommandError::invalid_argument(format!("{k} must be text")))?
        .trim();
    if value.is_empty() {
        return Ok(None);
    }
    if value.chars().count() > max {
        return Err(CommandError::invalid_argument(format!(
            "{k} must be at most {max} characters"
        )));
    }
    Ok(Some(value.to_owned()))
}

pub fn usize_arg(a: &Value, k: &str, max: usize) -> Result<Option<usize>, CommandError> {
    a.get(k)
        .map(|v| {
            v.as_u64()
                .filter(|n| *n <= max as u64)
                .map(|n| n as usize)
                .ok_or_else(|| CommandError::invalid_argument(format!("{k} is out of range")))
        })
        .transpose()
}

pub fn string_array(a: &Value, k: &str, max: usize) -> Result<Vec<String>, CommandError> {
    let v = a
        .get(k)
        .and_then(Value::as_array)
        .ok_or_else(|| CommandError::invalid_argument(format!("{k} must be an array")))?;
    if v.len() > max {
        return Err(CommandError::invalid_argument(format!(
            "{k} has too many items"
        )));
    }
    v.iter()
        .map(|x| {
            x.as_str()
                .filter(|s| !s.is_empty() && s.len() <= 500)
                .map(str::to_owned)
                .ok_or_else(|| CommandError::invalid_argument(format!("Invalid value in {k}")))
        })
        .collect()
}

pub fn artist_arg(a: &Value) -> Result<ArtistRef, CommandError> {
    let value = a
        .get("artist")
        .cloned()
        .ok_or_else(|| CommandError::invalid_argument("artist is required"))?;
    let artist: ArtistRef =
        serde_json::from_value(value).map_err(|e| CommandError::invalid_argument(e.to_string()))?;
    if !matches!(
        artist.provider.as_str(),
        "musicbrainz" | "discogs" | "youtube-music" | "bandcamp"
    ) || artist.id.is_empty()
        || artist.id.len() > 128
        || (artist.provider == "bandcamp"
            && burrata_providers::bandcamp_artist_http::native_artist_origin(&artist.id).is_none())
    {
        return Err(CommandError::invalid_argument(
            "artist must contain a supported provider and ID",
        ));
    }
    Ok(artist)
}
pub fn release_arg(a: &Value) -> Result<ArtistReleaseRef, CommandError> {
    let value = a
        .get("release")
        .cloned()
        .ok_or_else(|| CommandError::invalid_argument("release is required"))?;
    let release: ArtistReleaseRef =
        serde_json::from_value(value).map_err(|e| CommandError::invalid_argument(e.to_string()))?;
    if !matches!(
        release.release.provider.as_str(),
        "musicbrainz" | "discogs" | "youtube-music" | "bandcamp"
    ) || release.release.id.is_empty()
        || release.release.id.len() > 128
        || release.title.trim().is_empty()
        || release.title.chars().count() > 500
    {
        return Err(CommandError::invalid_argument(
            "release must contain a supported provider, ID, and title",
        ));
    }
    Ok(release)
}
pub fn cursor_arg(a: &Value) -> Result<Option<&str>, CommandError> {
    // A first page sends `"cursor": null` (the page has no cursor yet); that is the same as no cursor.
    a.get("cursor")
        .filter(|value| !value.is_null())
        .map(|value| {
            value.as_str().filter(|s| s.len() <= 100).ok_or_else(|| {
                CommandError::invalid_argument("cursor must be a string of at most 100 characters")
            })
        })
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_null_cursor_means_the_first_page() {
        assert_eq!(cursor_arg(&json!({})).unwrap(), None);
        assert_eq!(cursor_arg(&json!({"cursor": null})).unwrap(), None);
        assert_eq!(cursor_arg(&json!({"cursor": "abc"})).unwrap(), Some("abc"));
        assert!(cursor_arg(&json!({"cursor": 5})).is_err());
    }

    #[test]
    fn malformed_arguments_are_rejected_with_the_contract_messages() {
        let missing = str_arg(&json!({}), "query", 50).unwrap_err();
        assert_eq!(missing.code.as_str(), "INVALID_ARGUMENT");
        assert_eq!(missing.message, "query is required");
        assert_eq!(
            string_array(&json!({"ids":[4]}), "ids", 5)
                .unwrap_err()
                .message,
            "Invalid value in ids"
        );
        assert_eq!(
            usize_arg(&json!({"limit":101}), "limit", 100)
                .unwrap_err()
                .message,
            "limit is out of range"
        );
        assert_eq!(optional_str_arg(&json!({"q":"  "}), "q", 5).unwrap(), None);
        assert!(require_no_arguments(&json!({}), "x").is_ok());
        assert_eq!(
            require_no_arguments(&json!({"a":1}), "x")
                .unwrap_err()
                .message,
            "x takes no arguments"
        );
    }
}
