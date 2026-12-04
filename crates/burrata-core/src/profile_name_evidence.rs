//! Name-only evidence from already validated cached artist profiles.
use std::collections::BTreeSet;

pub struct ValidatedArtistProfileNames<'a> {
    pub artist_id: &'a str,
    pub normalized_names: BTreeSet<String>,
}

/// Both names must occur on one profile. Duplicate rows for the same ID count once.
pub fn unique_artist_id<'a>(
    requested: &str,
    candidate: &str,
    profiles: impl IntoIterator<Item = ValidatedArtistProfileNames<'a>>,
) -> Option<&'a str> {
    let matching: BTreeSet<_> = profiles
        .into_iter()
        .filter(|profile| {
            profile.normalized_names.contains(requested)
                && profile.normalized_names.contains(candidate)
        })
        .map(|profile| profile.artist_id)
        .collect();
    if matching.len() == 1 {
        matching.into_iter().next()
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_alias_requires_both_names_on_one_unambiguous_owner() {
        let cases: &[(&[(&str, &[&str])], Option<&str>)] = &[
            (&[], None),
            (&[("a", &["request", "candidate"])], Some("a")),
            (
                &[
                    ("a", &["request", "candidate"]),
                    ("a", &["candidate", "request"]),
                ],
                Some("a"),
            ),
            (&[("a", &["request"]), ("a", &["candidate"])], None),
            (
                &[
                    ("a", &["request", "candidate"]),
                    ("b", &["request", "candidate"]),
                ],
                None,
            ),
            (
                &[("a", &["unrelated"]), ("b", &["request", "candidate"])],
                Some("b"),
            ),
        ];
        for &(rows, expected) in cases {
            let profiles = rows
                .iter()
                .map(|&(artist_id, names)| ValidatedArtistProfileNames {
                    artist_id,
                    normalized_names: names.iter().map(|name| (*name).to_owned()).collect(),
                });
            assert_eq!(
                unique_artist_id("request", "candidate", profiles),
                expected,
                "{rows:?}"
            );
        }
    }
}
