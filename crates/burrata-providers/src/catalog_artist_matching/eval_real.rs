//! Linking rules against real public catalogue metadata (names, titles, durations and IDs from
//! MusicBrainz and Deezer; see the fixture for source and date). The rules were not tuned on
//! these pairs. A wrong link is a failure; found links are only reported.

use super::*;
use crate::artists::ArtistRef;
use crate::catalog_artist_corroboration::{
    name_matches, resolve_with_settings, ArtistLinkingSettings, Candidate, Resolution,
};
use serde_json::Value;
use std::collections::BTreeMap;

fn catalog(row: &Value) -> CatalogEvidence {
    CatalogEvidence {
        releases: serde_json::from_value(row["releases"].clone()).unwrap(),
        recordings: serde_json::from_value(row["recordings"].clone()).unwrap(),
        country: row["country"].as_str().map(str::to_owned),
        ..CatalogEvidence::default()
    }
}

/// The rule that linked the pair, if any.
fn linked_by(artist: &Value, other: &Value, recordings: bool) -> Option<&'static str> {
    let name = artist["name"].as_str().unwrap();
    let other_name = other["name"].as_str().unwrap();
    let aliases: Vec<String> = serde_json::from_value(artist["aliases"].clone()).unwrap();
    let mut seed = catalog(artist);
    let mut found = catalog(other);
    if !recordings {
        seed.recordings.clear();
        found.recordings.clear();
    }
    let candidate = Candidate {
        artist: ArtistRef {
            provider: "deezer".into(),
            id: "1".into(),
        },
        name: other_name.into(),
        is_label: false,
        official_channel: false,
        same_name_count_in_provider: 1,
        verified_alias_match: !name_matches(name, &[], other_name)
            && name_matches(name, &aliases, other_name),
        catalog: Some(found),
    };
    let anchor = ArtistRef {
        provider: "musicbrainz".into(),
        id: "00000000-0000-4000-8000-000000000001".into(),
    };
    match resolve_with_settings(
        name,
        &aliases,
        Some(&anchor),
        "deezer",
        true,
        false,
        &seed,
        &[candidate],
        &ArtistLinkingSettings::default(),
    ) {
        Resolution::Linked { evidence, .. } => Some(evidence.kind_code()),
        _ => None,
    }
}

#[test]
fn real_catalogue_pairs_never_link_different_artists() {
    let data: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/cross-script-artists/pairs.json"
    ))
    .unwrap();
    let pairs = |key: &str| data[key].as_array().unwrap().clone();
    let (same, different) = (pairs("same"), pairs("different"));
    assert!(same.len() >= 25 && different.len() >= 40);
    let mut wrong = Vec::new();
    for recordings in [false, true] {
        for (kind, rows) in [("same", &same), ("different", &different)] {
            let mut by_rule = BTreeMap::<&str, usize>::new();
            for row in rows.iter() {
                let artist = &data["artists"][row[0].as_str().unwrap()];
                let other = &data["deezer"][row[1].as_str().unwrap()];
                let Some(rule) = linked_by(artist, other, recordings) else {
                    continue;
                };
                *by_rule.entry(rule).or_default() += 1;
                let label = format!(
                    "{rule} recordings={recordings}: {} / {}",
                    artist["name"], other["name"]
                );
                println!("{kind} {label}");
                if kind == "different" {
                    wrong.push(label);
                }
            }
            println!(
                "recordings={recordings} {kind}: {} of {} linked {by_rule:?}",
                by_rule.values().sum::<usize>(),
                rows.len()
            );
        }
    }
    // Rule M on its own (the resolver reaches it only for pairs no other rule linked).
    for recordings in [false, true] {
        for (kind, rows) in [("same", &same), ("different", &different)] {
            let mut linked = 0;
            for row in rows.iter() {
                let artist = &data["artists"][row[0].as_str().unwrap()];
                let other = &data["deezer"][row[1].as_str().unwrap()];
                let mut seed = catalog(artist);
                let mut found = catalog(other);
                if !recordings {
                    seed.recordings.clear();
                    found.recordings.clear();
                }
                if matches!(
                    decide(&seed, &[&found], Rule::Hybrid),
                    Decision::Linked { .. }
                ) {
                    linked += 1;
                    let label = format!("M: {} / {}", artist["name"], other["name"]);
                    println!("{kind} recordings={recordings} {label}");
                    if kind == "different" {
                        wrong.push(label);
                    }
                }
            }
            println!(
                "recordings={recordings} {kind}: M alone links {linked} of {}",
                rows.len()
            );
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
