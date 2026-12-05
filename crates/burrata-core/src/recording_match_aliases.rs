//! Candidate-scoped name aliases backed by already cached MusicBrainz artist
//! profiles. An alias here changes only the artist on a temporary Track value;
//! it never establishes a global identity mapping.
use crate::{
    models::{Candidate, Track},
    profile_name_evidence::{unique_artist_id, ValidatedArtistProfileNames},
};
use serde_json::Value;
use std::{collections::BTreeSet, sync::Arc};

fn norm(name: &str) -> String {
    crate::matching::normalize_single_artist_name(name)
}

/// Structured primary artist evidence. Uploader/channel labels are purposely
/// excluded: they describe the source account, not necessarily the recording.
fn candidate_primary(candidate: &Candidate) -> Option<String> {
    let structured = candidate.source_metadata.as_ref().and_then(|meta| {
        ["artists", "artistNames"]
            .iter()
            .find_map(|key| {
                meta[*key]
                    .as_array()
                    .and_then(|a| a.first())
                    .and_then(Value::as_str)
            })
            .or_else(|| {
                ["artist", "catalogArtist"]
                    .iter()
                    .find_map(|key| meta[*key].as_str())
            })
    });
    structured
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .or_else(|| caption_primary(&candidate.title))
}

fn caption_primary(title: &str) -> Option<String> {
    let title = title.trim();
    // Only accept the conventional "Artist - Title" caption prefix. Do not
    // infer a performer from arbitrary title text or from uploader metadata.
    let (artist, _) = title.split_once(" - ")?;
    let artist = artist.trim();
    (!artist.is_empty() && artist.len() <= 256).then(|| artist.to_owned())
}

fn valid_mbid(id: &str) -> bool {
    let parts = id.split('-').collect::<Vec<_>>();
    parts.len() == 5
        && [8, 4, 4, 4, 12]
            .iter()
            .zip(parts)
            .all(|(len, part)| part.len() == *len && part.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn profile_names(profile: &Value) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for key in ["name", "canonicalName"] {
        if let Some(name) = profile[key].as_str() {
            let normalized = norm(name);
            if !normalized.is_empty() {
                names.insert(normalized);
            }
        }
    }
    if let Some(aliases) = profile["aliases"].as_array() {
        for alias in aliases {
            let name = alias.as_str().or_else(|| alias["name"].as_str());
            if let Some(name) = name {
                let normalized = norm(name);
                if !normalized.is_empty() {
                    names.insert(normalized);
                }
            }
        }
    }
    names
}

/// Resolve a candidate-scoped spelling variant using caller-owned raw profile
/// lookups. The callback may memoize rows for one enclosing matching operation;
/// this function still requires one uniquely identified profile to carry both
/// exact normalized names before returning a temporary track variant.
pub fn scoped_name_alias_with_lookup<F>(
    track: &Track,
    candidate: &Candidate,
    mut profiles_for_name: F,
) -> Option<(Track, String)>
where
    F: FnMut(&str) -> Arc<[Value]>,
{
    let requested = norm(&track.artist);
    let candidate_raw = candidate_primary(candidate)?;
    let candidate_name = norm(&candidate_raw);
    if requested.is_empty() || candidate_name.is_empty() || requested == candidate_name {
        return None;
    }

    let requested_profiles = profiles_for_name(&track.artist);
    let candidate_profiles = profiles_for_name(&candidate_raw);
    let profiles = requested_profiles
        .iter()
        .chain(candidate_profiles.iter())
        .filter_map(|profile| {
            let artist = if profile.get("artist").is_some() {
                &profile["artist"]
            } else {
                profile
            };
            let id = artist["id"].as_str().or(profile["id"].as_str())?;
            if !valid_mbid(id) {
                return None;
            }
            Some(ValidatedArtistProfileNames {
                artist_id: id,
                normalized_names: profile_names(artist)
                    .into_iter()
                    .chain(profile_names(profile))
                    .collect(),
            })
        });
    let musicbrainz_artist_id = unique_artist_id(&requested, &candidate_name, profiles)?;
    let mut alias = track.clone();
    alias.artist = candidate_primary(candidate)?;
    Some((alias, musicbrainz_artist_id.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_structured_artist_or_caption_prefix_is_candidate_primary() {
        let mut c = Candidate {
            uploader: Some("Lakis Chalkias".into()),
            title: "To Miroloi tis Manas".into(),
            ..Candidate::default()
        };
        assert_eq!(candidate_primary(&c), None);
        c.title = "Lakis Chalkias - To Miroloi tis Manas".into();
        assert_eq!(candidate_primary(&c).as_deref(), Some("Lakis Chalkias"));
        c.source_metadata = Some(json!({"artists":["Lakis Halkias", "Ensemble 127.626"]}));
        assert_eq!(candidate_primary(&c).as_deref(), Some("Lakis Halkias"));
    }

    #[test]
    fn profile_alias_names_are_exactly_normalized() {
        let names = profile_names(&json!({"name":"Lakis Halkias","aliases":["Lakis Chalkias"]}));
        assert!(names.contains(&norm("Lakis Chalkias")));
        assert!(names.contains(&norm("Lakis Halkias")));
        assert!(!names.contains(&norm("Lakis Halkias and Ensemble 127.626")));
    }
}
