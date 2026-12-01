//! Catalog-only evidence for linking artist identities after the Tier 1 lookup.
use crate::{
    artists::ArtistRef,
    recording_identity::{normalize_isrc, search_fold},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReleaseEvidence {
    pub title: String,
    pub year: Option<u16>,
    pub track_count: Option<u32>,
    pub single: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RecordingEvidence {
    pub title: String,
    pub duration_seconds: Option<f64>,
    pub isrc: Option<String>,
    /// Stable release identity within this catalog, when available.
    pub release_id: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CatalogEvidence {
    pub releases: Vec<ReleaseEvidence>,
    pub recordings: Vec<RecordingEvidence>,
}

impl CatalogEvidence {
    pub(crate) fn readable(&self) -> bool {
        !self.releases.is_empty() || !self.recordings.is_empty()
    }

    pub(crate) fn bounded(&self) -> bool {
        self.releases.len() <= 100
            && self.recordings.len() <= 100
            && self
                .releases
                .iter()
                .all(|release| release.title.len() <= 1024)
            && self.recordings.iter().all(|track| {
                track.title.len() <= 1024
                    && track.isrc.as_ref().is_none_or(|isrc| isrc.len() <= 32)
                    && track.release_id.as_ref().is_none_or(|id| id.len() <= 1024)
            })
    }
}

pub(crate) struct Candidate {
    pub artist: ArtistRef,
    pub name: String,
    pub is_label: bool,
    pub catalog: Option<CatalogEvidence>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "rule")]
pub(crate) enum Proof {
    E1 { isrcs: Vec<String> },
    E2 { releases: Vec<String> },
    E3 { recordings: Vec<String> },
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub(crate) enum Resolution {
    Linked { artist: ArtistRef, evidence: Proof },
    Possible { artists: Vec<ArtistRef> },
    NotLinked,
    ManuallyUnlinked,
    ManuallyLinked { artist: ArtistRef },
}

fn name_key(name: &str) -> String {
    let compatible = icu_normalizer::ComposingNormalizerBorrowed::new_nfkc().normalize(name);
    let folded = search_fold(
        &compatible
            .replace(['&', '+'], " and ")
            .replace(['ß', 'ẞ'], "ss")
            .to_lowercase()
            .replace('ς', "σ"),
    );
    folded.strip_prefix("the ").unwrap_or(&folded).to_owned()
}

pub(crate) fn name_matches(name: &str, aliases: &[String], candidate: &str) -> bool {
    let key = name_key(candidate);
    !key.is_empty()
        && std::iter::once(name)
            .chain(aliases.iter().map(String::as_str))
            .any(|name| name_key(name) == key)
}

fn numbered_suffix(word: &str) -> bool {
    !word.is_empty()
        && (word.bytes().all(|c| c.is_ascii_digit())
            || word.bytes().all(|c| b"ivxlcdm".contains(&c)))
}

fn eligible_release(title: &str, name: &str, aliases: &[String]) -> bool {
    const GENERIC: &[&str] = &[
        "self titled",
        "eponymous",
        "live",
        "live album",
        "greatest hits",
        "best of",
        "the best of",
        "demo",
        "demos",
        "ep",
        "single",
        "singles",
        "remix",
        "remixes",
        "untitled",
        "mixtape",
        "mixtapes",
        "compilation",
        "collection",
        "anthology",
    ];
    title.chars().count() > 3
        && !name_matches(name, aliases, title)
        && !GENERIC.iter().any(|stem| {
            title == *stem
                || title
                    .strip_prefix(*stem)
                    .and_then(|suffix| suffix.strip_prefix(' '))
                    .is_some_and(|suffix| {
                        suffix.split_whitespace().all(|word| {
                            numbered_suffix(word)
                                || matches!(word, "vol" | "volume" | "part" | "pt" | "collection")
                        })
                    })
        })
}

fn eligible_recording(title: &str, name: &str, aliases: &[String]) -> bool {
    title.chars().count() > 3
        && !name_matches(name, aliases, title)
        && !matches!(
            title,
            "intro"
                | "outro"
                | "interlude"
                | "skit"
                | "prelude"
                | "reprise"
                | "untitled"
                | "hidden track"
                | "bonus track"
        )
        && !["track ", "untitled "]
            .iter()
            .any(|stem| title.strip_prefix(*stem).is_some_and(numbered_suffix))
}

fn comparable_releases(left: &ReleaseEvidence, right: &ReleaseEvidence) -> bool {
    left.year
        .zip(right.year)
        .is_none_or(|(a, b)| a.abs_diff(b) <= 1)
        && ((left.single && right.single)
            || left
                .track_count
                .zip(right.track_count)
                .is_some_and(|(a, b)| a > 0 && b > 0 && a.abs_diff(b) <= 2))
}

fn corroborate(
    name: &str,
    aliases: &[String],
    seed: &CatalogEvidence,
    candidate: &CatalogEvidence,
) -> Option<Proof> {
    let isrcs = |catalog: &CatalogEvidence| -> BTreeSet<_> {
        catalog
            .recordings
            .iter()
            .filter_map(|track| track.isrc.as_deref().and_then(normalize_isrc))
            .collect()
    };
    let shared: Vec<_> = isrcs(seed)
        .intersection(&isrcs(candidate))
        .take(3)
        .cloned()
        .collect();
    if !shared.is_empty() {
        return Some(Proof::E1 { isrcs: shared });
    }

    let mut releases = BTreeMap::<String, Vec<&ReleaseEvidence>>::new();
    for release in &seed.releases {
        let title = search_fold(&release.title);
        if eligible_release(&title, name, aliases) {
            releases.entry(title).or_default().push(release);
        }
    }
    let shared_releases: Vec<_> = candidate
        .releases
        .iter()
        .filter_map(|release| {
            let title = search_fold(&release.title);
            releases
                .get(&title)?
                .iter()
                .any(|seed| comparable_releases(seed, release))
                .then_some(title)
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .take(2)
        .collect();
    if shared_releases.len() == 2 {
        return Some(Proof::E2 {
            releases: shared_releases,
        });
    }

    let mut durations = BTreeMap::<String, Vec<f64>>::new();
    for track in &candidate.recordings {
        if let Some(duration) = track.duration_seconds.filter(|d| d.is_finite() && *d > 0.0) {
            durations
                .entry(search_fold(&track.title))
                .or_default()
                .push(duration);
        }
    }
    let mut shared_recordings = BTreeMap::<String, BTreeSet<&str>>::new();
    for track in &seed.recordings {
        let Some((duration, release)) = track.duration_seconds.zip(track.release_id.as_deref())
        else {
            continue;
        };
        let title = search_fold(&track.title);
        if eligible_recording(&title, name, aliases)
            && !release.is_empty()
            && duration.is_finite()
            && duration > 0.0
            && durations
                .get(&title)
                .is_some_and(|values| values.iter().any(|d| (d - duration).abs() <= 3.0))
        {
            shared_recordings.entry(title).or_default().insert(release);
        }
    }
    if shared_recordings.len() < 3 {
        return None;
    }
    let mut recordings = shared_recordings.iter();
    let (first, first_releases) = recordings.next()?;
    let (second, _) = shared_recordings.iter().find(|(title, releases)| {
        *title != first
            && first_releases
                .iter()
                .any(|left| releases.iter().any(|right| left != right))
    })?;
    let third = shared_recordings
        .keys()
        .find(|title| *title != first && *title != second)?;
    Some(Proof::E3 {
        recordings: vec![first.clone(), second.clone(), third.clone()],
    })
}

/// Evaluate the complete candidate roster for one provider. Callers must fetch
/// evidence within their request budget and must not submit a partial roster as
/// proof of uniqueness when an eligible candidate could not be evaluated.
pub(crate) fn resolve(
    name: &str,
    aliases: &[String],
    provider: &str,
    tier_one_readable: bool,
    manually_unlinked: bool,
    seed: &CatalogEvidence,
    candidates: &[Candidate],
) -> Resolution {
    if manually_unlinked {
        return Resolution::ManuallyUnlinked;
    }
    if !tier_one_readable {
        return Resolution::NotLinked;
    }
    let mut possible = Vec::new();
    let mut qualified = Vec::new();
    let mut seen = BTreeSet::new();
    let mut complete = true;
    for candidate in candidates.iter().take(5) {
        if candidate.is_label
            || candidate.artist.provider != provider
            || candidate.artist.id.is_empty()
            || !name_matches(name, aliases, &candidate.name)
            || !seen.insert(&candidate.artist.id)
        {
            continue;
        }
        possible.push(candidate.artist.clone());
        if let Some(catalog) = &candidate.catalog {
            if let Some(evidence) = corroborate(name, aliases, seed, catalog) {
                qualified.push((candidate.artist.clone(), evidence));
            }
        } else {
            complete = false;
        }
    }
    if !complete {
        return Resolution::Possible { artists: possible };
    }
    match qualified.len() {
        1 => {
            let (artist, evidence) = qualified.pop().expect("one qualified artist");
            Resolution::Linked { artist, evidence }
        }
        2.. => Resolution::Possible {
            artists: qualified.into_iter().map(|(artist, _)| artist).collect(),
        },
        _ if !possible.is_empty() => Resolution::Possible { artists: possible },
        _ => Resolution::NotLinked,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(title: &str, year: u16, count: u32) -> ReleaseEvidence {
        ReleaseEvidence {
            title: title.into(),
            year: Some(year),
            track_count: Some(count),
            single: false,
        }
    }

    fn candidate(id: &str, name: &str, releases: Vec<ReleaseEvidence>) -> Candidate {
        Candidate {
            artist: ArtistRef {
                provider: "youtube-music".into(),
                id: id.into(),
            },
            name: name.into(),
            is_label: false,
            catalog: Some(CatalogEvidence {
                releases,
                recordings: vec![],
            }),
        }
    }

    fn resolve_fixture(name: &str, seed: &CatalogEvidence, candidates: &[Candidate]) -> Resolution {
        resolve(name, &[], "youtube-music", true, false, seed, candidates)
    }

    #[test]
    fn release_evidence_requires_distinct_specific_titles_and_a_unique_namesake() {
        let seed = CatalogEvidence {
            releases: vec![
                release("Live", 2016, 8),
                release("Victory Lap", 2018, 16),
                release("Crenshaw", 2013, 21),
            ],
            ..CatalogEvidence::default()
        };
        let nipsey = || {
            vec![
                release("Victory Lap", 2019, 18),
                release("Crenshaw", 2013, 20),
            ]
        };
        let one = vec![
            release("Victory Lap", 2018, 16),
            release("Victory Lap", 2018, 16),
        ];
        assert!(
            matches!(resolve_fixture("Nipsey Hussle", &seed, &[candidate("real", "Nipsey Hussle", nipsey()), candidate("namesake", "Nipsey Hussle", one)]), Resolution::Linked { artist, evidence: Proof::E2 { .. } } if artist.id == "real")
        );
        assert!(
            matches!(resolve_fixture("Nipsey Hussle", &seed, &[candidate("a", "Nipsey Hussle", nipsey()), candidate("b", "Nipsey Hussle", nipsey())]), Resolution::Possible { artists } if artists.len() == 2)
        );
        assert!(matches!(
            resolve_fixture(
                "Kaval",
                &seed,
                &[candidate("live", "Kaval", vec![release("Live", 2016, 8)])]
            ),
            Resolution::Possible { .. }
        ));
        assert!(matches!(
            resolve_fixture(
                "Nipsey Hussle",
                &seed,
                &[candidate(
                    "one",
                    "Nipsey Hussle",
                    vec![release("Crenshaw", 2013, 21)]
                )]
            ),
            Resolution::Possible { .. }
        ));
        assert_eq!(
            resolve(
                "Nipsey Hussle",
                &[],
                "youtube-music",
                true,
                true,
                &seed,
                &[candidate("real", "Nipsey Hussle", nipsey())]
            ),
            Resolution::ManuallyUnlinked
        );
    }

    #[test]
    fn an_unevaluated_namesake_cannot_establish_uniqueness() {
        let releases = || {
            vec![
                release("Victory Lap", 2018, 16),
                release("Crenshaw", 2013, 21),
            ]
        };
        let seed = CatalogEvidence {
            releases: releases(),
            ..CatalogEvidence::default()
        };
        let proven = candidate("real", "Nipsey Hussle", releases());
        let mut pending = candidate("pending", "Nipsey Hussle", vec![]);
        pending.catalog = None;
        assert!(matches!(
            resolve_fixture("Nipsey Hussle", &seed, &[proven, pending]),
            Resolution::Possible { artists } if artists.len() == 2
        ));
    }

    #[test]
    fn a_label_cannot_link_even_with_matching_releases() {
        let releases = || {
            vec![
                release("Victory Lap", 2018, 16),
                release("Crenshaw", 2013, 21),
            ]
        };
        let seed = CatalogEvidence {
            releases: releases(),
            ..CatalogEvidence::default()
        };
        let mut label = candidate("label", "Nipsey Hussle", releases());
        label.is_label = true;
        assert_eq!(
            resolve_fixture("Nipsey Hussle", &seed, &[label]),
            Resolution::NotLinked
        );
    }

    #[test]
    fn names_fold_compatibility_accents_articles_and_conjunctions() {
        assert!(name_matches("The Ｂéla + Gábor", &[], "Bela & Gabor"));
        assert!(name_matches("The Original", &["Straße".into()], "STRASSE"));
        assert!(name_matches("Bela & Gabor", &[], "Bela and Gabor"));
        assert!(!name_matches("Bela & Gabor", &[], "Bela or Gabor"));
    }

    #[test]
    fn generic_titles_exclude_filler_without_excluding_named_venues() {
        for title in [
            "Greatest Hits Vol. 2",
            "Best of 2010",
            "Live 1998",
            "Demos Part II",
            "Singles Collection",
        ] {
            assert!(
                !eligible_release(&search_fold(title), "Kaval", &[]),
                "{title}"
            );
        }
        assert!(eligible_release("live at wembley", "Kaval", &[]));
        let fixture = || CatalogEvidence {
            recordings: ["Intro", "Outro", "Interlude"]
                .into_iter()
                .enumerate()
                .map(|(index, title)| RecordingEvidence {
                    title: title.into(),
                    duration_seconds: Some(25.0),
                    isrc: None,
                    release_id: Some(index.to_string()),
                })
                .collect(),
            ..CatalogEvidence::default()
        };
        assert_eq!(corroborate("Kaval", &[], &fixture(), &fixture()), None);
        assert!(!eligible_recording("track 99", "Kaval", &[]));
        assert!(!eligible_recording("untitled iv", "Kaval", &[]));
    }

    #[test]
    fn non_latin_names_are_not_transliterated_or_collapsed() {
        assert!(name_matches("Сергей", &[], "СЕРГЕЙ"));
        assert!(!name_matches("Сергей", &[], "Сэргэй"));
        assert!(!name_matches("Сергей", &[], "Sergey"));
        assert!(name_matches("東京", &[], "東京"));
        assert!(!name_matches("東京", &[], "とうきょう"));
        assert!(!name_matches("浩司", &[], "康二"));
        assert!(name_matches("ΟΣ", &[], "οσ"));
    }

    #[test]
    fn e3_requires_distinct_recordings_across_releases_and_loses_to_isrc() {
        let catalog = |split: bool, isrc: Option<&str>| CatalogEvidence {
            recordings: (0..3)
                .map(|i| RecordingEvidence {
                    title: format!("Song {i}"),
                    duration_seconds: Some(120.0),
                    release_id: Some(if split && i == 2 { "second" } else { "first" }.into()),
                    isrc: if i == 0 {
                        isrc.map(str::to_owned)
                    } else {
                        None
                    },
                })
                .collect(),
            ..CatalogEvidence::default()
        };
        assert!(matches!(
            corroborate(
                "Nipsey Hussle",
                &[],
                &catalog(true, None),
                &catalog(false, None)
            ),
            Some(Proof::E3 { .. })
        ));
        assert_eq!(
            corroborate(
                "Nipsey Hussle",
                &[],
                &catalog(false, None),
                &catalog(false, None)
            ),
            None
        );
        assert_eq!(
            corroborate(
                "Nipsey Hussle",
                &[],
                &catalog(true, Some("USABC1234567")),
                &catalog(false, Some("US-ABC-12-34567"))
            ),
            Some(Proof::E1 {
                isrcs: vec!["USABC1234567".into()]
            })
        );
    }
}
