//! One shared list of every verified name an artist is known by, for search and matching.
//!
//! Sources are only cached or recorded evidence: the credited name, MusicBrainz artist names and
//! aliases (with locales), and verified playback credit aliases. Names are never transliterated or
//! guessed. A name-only match must equal the profile name or an alias exactly, so a different
//! artist with a similar name cannot contribute names.
use crate::{artist_credit_aliases, models::Track, Store};
use serde_json::Value;

pub const MAX_ARTIST_NAMES: usize = 8;
const MB_PROFILE_CACHE: &str = "artists.profile.musicbrainz";
const LYRICS_PROFILE_CACHE: &str = "lyrics.alias-artist.musicbrainz.v1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NameSource {
    Credited,
    MusicBrainzName,
    MusicBrainzAlias { locale: Option<String> },
    VerifiedPlayback,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchName {
    pub name: String,
    pub source: NameSource,
}

/// How the profile was tied to the artist being searched.
#[derive(Clone, Copy, Debug)]
pub enum Identity<'a> {
    /// The artist ID was verified elsewhere (a verified recording occurrence or a verified
    /// provider-to-MusicBrainz binding).
    Verified,
    /// Only the credited name ties them: it must equal the profile name or an alias exactly.
    ByName(&'a str),
}

fn push(names: &mut Vec<SearchName>, name: &str, source: NameSource) {
    let name = name.trim();
    if names.len() >= MAX_ARTIST_NAMES
        || name.is_empty()
        || name.chars().count() > 120
        || name.chars().any(char::is_control)
    {
        return;
    }
    let key = crate::matching::normalize(name);
    if names
        .iter()
        .all(|old| crate::matching::normalize(&old.name) != key && old.name != name)
    {
        names.push(SearchName {
            name: name.to_owned(),
            source,
        });
    }
}

/// Names from one MusicBrainz artist profile (`artist/{id}?inc=aliases`), credited name first.
/// Returns only the credited name when the profile does not belong to that artist.
pub fn musicbrainz_artist_names(
    credited: &str,
    profile: &Value,
    identity: Identity<'_>,
) -> Vec<SearchName> {
    let mut names = Vec::new();
    push(&mut names, credited, NameSource::Credited);
    let Some(primary) = profile["name"].as_str() else {
        return names;
    };
    let aliases: Vec<(&str, Option<&str>, bool)> = profile["aliases"]
        .as_array()
        .into_iter()
        .flatten()
        .take(64)
        .filter_map(|alias| {
            Some((
                crate::artists::vetted_musicbrainz_alias(alias)?,
                alias["locale"].as_str(),
                alias["primary"].as_bool().unwrap_or(false),
            ))
        })
        .collect();
    if let Identity::ByName(name) = identity {
        let same = |candidate: &str| crate::artists::exact_musicbrainz_alias(name, candidate);
        if !same(primary) && !aliases.iter().any(|(alias, _, _)| same(alias)) {
            return names;
        }
    }
    push(&mut names, primary, NameSource::MusicBrainzName);
    // Primary aliases for a locale are the names that locale's catalogs use.
    for want_primary in [true, false] {
        for (alias, locale, primary_alias) in &aliases {
            if *primary_alias == want_primary {
                push(
                    &mut names,
                    alias,
                    NameSource::MusicBrainzAlias {
                        locale: locale.map(str::to_owned),
                    },
                );
            }
        }
    }
    names
}

pub(crate) fn cached_profile(store: &Store, id: &str) -> Option<Value> {
    if !artist_credit_aliases::valid_musicbrainz_recording_id(id) {
        return None;
    }
    [MB_PROFILE_CACHE, LYRICS_PROFILE_CACHE]
        .into_iter()
        .filter_map(|namespace| store.get_provider_cache(namespace, id).ok().flatten())
        .find(|profile| profile["id"].as_str() == Some(id))
}

/// Verified MusicBrainz artist IDs for a track with a single credited artist.
pub(crate) fn verified_artist_ids(store: &Store, track: &Track) -> Vec<String> {
    let mut ids = Vec::new();
    if let Some(occurrence) = artist_credit_aliases::verified_musicbrainz_occurrence(store, track) {
        if occurrence.artist_ids.len() == 1 {
            ids.extend(occurrence.artist_ids);
        }
    }
    if let Some(credits) = artist_credit_aliases::verified_spotify_request_credit_refs(track) {
        if let [credit] = credits.as_slice() {
            if let Some(id) =
                crate::artist_alias_discovery::cached_spotify_musicbrainz_artist(store, &credit.id)
            {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
    }
    ids
}

/// Every known name for the track's artist, from cache only (no network). The credited name is
/// first. Multi-artist credits only gain names through verified playback credit renderings.
pub fn cached_track_artist_names(store: &Store, track: &Track, credited: &str) -> Vec<SearchName> {
    let mut names = Vec::new();
    push(&mut names, credited, NameSource::Credited);
    for id in verified_artist_ids(store, track) {
        if let Some(profile) = cached_profile(store, &id) {
            for name in musicbrainz_artist_names(credited, &profile, Identity::Verified) {
                push(&mut names, &name.name, name.source);
            }
        }
    }
    for name in artist_credit_aliases::cached_verified_playback_artist_aliases(store, track)
        .search_artist_candidates()
    {
        push(&mut names, &name, NameSource::VerifiedPlayback);
    }
    for name in crate::artist_alias_discovery::cached_scoped_name_aliases(store, track) {
        push(
            &mut names,
            &name,
            NameSource::MusicBrainzAlias { locale: None },
        );
    }
    names
}

/// Profile name plus every alias except MusicBrainz "Search hint" entries, unfiltered by locale
/// or type. Callers that already proved ownership of the profile use this for lexical matching.
pub fn musicbrainz_profile_names(profile: &Value) -> Vec<String> {
    let mut names: Vec<String> = profile["name"]
        .as_str()
        .map(str::to_owned)
        .into_iter()
        .collect();
    names.extend(
        profile["aliases"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|alias| {
                !alias["type"]
                    .as_str()
                    .is_some_and(|kind| kind.eq_ignore_ascii_case("Search hint"))
            })
            .filter_map(|alias| alias["name"].as_str())
            .map(str::to_owned),
    );
    names
}

/// Plain strings, credited first, for callers that only search by text.
pub fn name_strings(names: &[SearchName]) -> Vec<String> {
    names.iter().map(|name| name.name.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }
    fn strings(names: &[SearchName]) -> Vec<&str> {
        names.iter().map(|name| name.name.as_str()).collect()
    }

    #[test]
    fn cho_yong_pil_gains_every_script_from_either_romanisation() {
        let cho = fixture(include_str!(
            "../tests/fixtures/search-names/cho-yong-pil.json"
        ));
        for credited in ["Yong Pil Cho", "Cho Yong Pil", "조용필"] {
            let verified = musicbrainz_artist_names(credited, &cho, Identity::Verified);
            let list = strings(&verified);
            assert_eq!(list[0], credited);
            for expected in ["조용필", "チョー・ヨンピル", "赵容弼", "趙容弼"] {
                assert!(list.contains(&expected), "{credited}: {expected}");
            }
        }
        // "Yong Pil Cho" is not a MusicBrainz name: a name-only match must not borrow aliases.
        let by_name =
            musicbrainz_artist_names("Yong Pil Cho", &cho, Identity::ByName("Yong Pil Cho"));
        assert_eq!(strings(&by_name), vec!["Yong Pil Cho"]);
        let by_alias =
            musicbrainz_artist_names("Cho Yong Pil", &cho, Identity::ByName("Cho Yong Pil"));
        assert!(strings(&by_alias).contains(&"赵容弼"));
        let locales: Vec<_> = by_alias
            .iter()
            .filter_map(|name| match &name.source {
                NameSource::MusicBrainzAlias { locale } => locale.as_deref(),
                _ => None,
            })
            .collect();
        assert!(locales.contains(&"zh_Hans") && locales.contains(&"ja"));
    }

    #[test]
    fn greek_devanagari_and_arabic_native_names_come_from_the_profile_only() {
        let aliki = fixture(include_str!(
            "../tests/fixtures/search-names/aliki-vougiouklaki.json"
        ));
        let list = musicbrainz_artist_names(
            "Aliki Vougiouklaki",
            &aliki,
            Identity::ByName("Aliki Vougiouklaki"),
        );
        assert_eq!(
            strings(&list),
            vec!["Aliki Vougiouklaki", "Αλίκη Βουγιουκλάκη"]
        );
        let lata = fixture(include_str!(
            "../tests/fixtures/search-names/lata-mangeshkar.json"
        ));
        let list = musicbrainz_artist_names(
            "Lata Mangeshkar",
            &lata,
            Identity::ByName("Lata Mangeshkar"),
        );
        assert!(strings(&list).contains(&"लता मंगेशकर"));
        let fairuz = fixture(include_str!("../tests/fixtures/search-names/fairuz.json"));
        let list = musicbrainz_artist_names("Fairuz", &fairuz, Identity::ByName("Fairuz"));
        assert!(strings(&list).contains(&"فيروز"));
        assert!(list.len() <= MAX_ARTIST_NAMES);
    }

    #[test]
    fn no_aliases_means_no_invented_names_and_other_artists_contribute_nothing() {
        let vera = fixture(include_str!("../tests/fixtures/search-names/vera-grv.json"));
        let list = musicbrainz_artist_names("Vera GRV", &vera, Identity::ByName("Vera GRV"));
        assert_eq!(strings(&list), vec!["Vera GRV"]);
        let cho = fixture(include_str!(
            "../tests/fixtures/search-names/cho-yong-pil.json"
        ));
        let list = musicbrainz_artist_names("Vera GRV", &cho, Identity::ByName("Vera GRV"));
        assert_eq!(strings(&list), vec!["Vera GRV"]);
    }
}
