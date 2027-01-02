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

/// The argument when it is present and not JSON null. Every optional argument goes through this,
/// so `{"cursor": null}` means exactly what a missing cursor means (the old desktop commands took
/// `Option<T>`, and the web transport drops nulls).
pub fn present<'a>(a: &'a Value, k: &str) -> Option<&'a Value> {
    a.get(k).filter(|value| !value.is_null())
}

pub fn optional_u32_arg(a: &Value, k: &str) -> Result<Option<u32>, CommandError> {
    present(a, k)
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

pub(crate) fn release_window(
    a: &Value,
) -> Result<Option<burrata_core::release_date::ReleaseWindow>, CommandError> {
    burrata_core::release_date::ReleaseWindow::parse(
        optional_str_arg(a, "releaseFrom", 10)?.as_deref(),
        optional_str_arg(a, "releaseTo", 10)?.as_deref(),
    )
    .map_err(CommandError::invalid_argument)
}

/// Marks the "above the maximum" message so `handlers::call` can name the tool in front of it.
pub const ABOVE_MAXIMUM: &str = " is above the maximum ";

pub fn usize_arg(a: &Value, k: &str, max: usize) -> Result<Option<usize>, CommandError> {
    present(a, k)
        .map(|v| {
            let number = v.as_u64().ok_or_else(|| {
                CommandError::invalid_argument(format!("{k} must be a whole number of at least 0"))
            })?;
            if number > max as u64 {
                return Err(CommandError::invalid_argument(format!(
                    "{k} {number}{ABOVE_MAXIMUM}{max}"
                )));
            }
            Ok(number as usize)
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
        "musicbrainz" | "discogs" | "youtube-music" | "bandcamp" | "monochrome"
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
        "musicbrainz" | "discogs" | "youtube-music" | "bandcamp" | "monochrome" | "archive78"
    ) || release.release.id.is_empty()
        || release.release.id.len() > 200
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
    present(a, "cursor")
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
    fn monochrome_artist_and_release_are_supported() {
        let artist = json!({"provider":"monochrome","id":"123"});
        let args = json!({"artist":artist,"release":{"release":artist,"title":"Example","sourceUrl":"","credits":[]}});
        assert_eq!(artist_arg(&args).unwrap().provider, "monochrome");
        assert_eq!(release_arg(&args).unwrap().release.provider, "monochrome");
        assert!(artist_arg(&json!({"artist":{"provider":"unknown","id":"123"}})).is_err());
    }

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
            "limit 101 is above the maximum 100"
        );
        assert_eq!(
            usize_arg(&json!({"limit":-1}), "limit", 100)
                .unwrap_err()
                .message,
            "limit must be a whole number of at least 0"
        );
        assert_eq!(optional_str_arg(&json!({"q":"  "}), "q", 5).unwrap(), None);
        // JSON null is a missing argument, for every optional helper.
        let nulls = json!({"cursor":null,"limit":null,"offset":null,"q":null,"n":null});
        assert_eq!(cursor_arg(&nulls).unwrap(), None);
        assert_eq!(usize_arg(&nulls, "limit", 10).unwrap(), None);
        assert_eq!(optional_u32_arg(&nulls, "n").unwrap(), None);
        assert_eq!(optional_str_arg(&nulls, "q", 5).unwrap(), None);
        assert!(require_no_arguments(&json!({}), "x").is_ok());
        assert_eq!(
            require_no_arguments(&json!({"a":1}), "x")
                .unwrap_err()
                .message,
            "x takes no arguments"
        );
    }
}
