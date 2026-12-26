//! Name-independent artist linking ("option B"): decide whether two catalog identities are the
//! same artist from their releases and recordings alone, whatever script their names use.
//!
//! A *strong match* is one of:
//! - a release whose title is equal after folding, with year within 1 and a compatible track count;
//! - an ordered track list (4+ recordings of one release) whose durations agree within 2 s and
//!   whose release years do not conflict, even when every title is in another script;
//! - a recording with an equal folded title or ISRC and a duration within 2 s, whose releases do
//!   not disagree about the year (this rejects covers and compilations).
//!
//! The rule is deliberately conservative: see [`Rule::Hybrid`].

use crate::catalog_artist_corroboration::{
    fold_title_for_comparison, normalize_country_token, CatalogEvidence, RecordingEvidence,
};
use crate::recording_identity::normalize_isrc;
use std::collections::{BTreeMap, BTreeSet};

pub const DURATION_TOLERANCE_SECONDS: f64 = 2.0;
pub const YEAR_TOLERANCE: u16 = 1;
/// An ordered duration list is only a strong match from this many tracks of one release.
const MIN_TRACKLIST: usize = 4;
pub const MARKER: &str = "linked by matching releases";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchKind {
    Release,
    TrackList,
    Track,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrongMatch {
    pub kind: MatchKind,
    pub label: String,
    /// The title is long or unusual enough that a coincidence between two unrelated artists is
    /// unlikely (a short one-word title such as "Home" is not).
    pub distinct: bool,
}

#[derive(Debug, Clone, Default)]
pub struct PairScore {
    pub strong: Vec<StrongMatch>,
    pub conflicts: Vec<String>,
}

/// How many strong matches are needed, and how clear the lead must be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    /// `n` matches and a lead of at least one over the runner-up.
    Flat(u8),
    /// Two matches with a lead of two over the runner-up, otherwise three with a lead of one.
    Hybrid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Linked { index: usize, matches: Vec<String> },
    Ambiguous,
    NotLinked,
}

fn generic(folded: &str) -> bool {
    folded.is_empty()
        || matches!(
            folded,
            "intro"
                | "outro"
                | "interlude"
                | "skit"
                | "untitled"
                | "demo"
                | "live"
                | "remix"
                | "single"
                | "album"
                | "instrumental"
                | "greatest hits"
                | "best of"
                | "the best of"
                | "collection"
                | "compilation"
                | "anthology"
        )
}

const VARIANT_WORDS: &[&str] = &[
    "tribute",
    "cover",
    "covers",
    "karaoke",
    "live",
    "remix",
    "remixes",
    "instrumental",
    "demo",
    "acoustic",
    "rehearsal",
    "version",
    "edit",
];

fn variant_bracket(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.rfind(['(', '[']).is_some_and(|open| {
        crate::recording_identity::search_fold(&trimmed[open..])
            .split(|c: char| !c.is_alphanumeric())
            .any(|word| VARIANT_WORDS.contains(&word))
    })
}

/// Folded title for matching, or `None` for generic titles and for bracketed variants
/// (tribute, cover, live, remix...) that are not evidence of the same artist.
fn title_key(raw: &str) -> Option<String> {
    if variant_bracket(raw) {
        return None;
    }
    let folded = strip_ordinal_prefix(&fold_title_for_comparison(raw));
    (!generic(&folded)).then_some(folded)
}

/// Drop a leading album number ("17집 Ambition", "19th Hello", "Vol. 3 Title"): catalogs that
/// number a discography prefix the title with it while others list the bare title. The bare
/// title must stay non-empty, so a title that is only a number is left alone.
fn strip_ordinal_prefix(folded: &str) -> String {
    let text = folded.trim();
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    let mut rest = text;
    if digits > 0 && digits <= 3 {
        let after = &text[digits..];
        let after_trim = after.trim_start();
        for suffix in ["집", "번째", "st ", "nd ", "rd ", "th "] {
            if let Some(tail) = after_trim.strip_prefix(suffix) {
                rest = tail;
                break;
            }
        }
    } else if let Some(tail) = ["vol.", "vol", "volume", "no.", "no"]
        .iter()
        .find_map(|word| text.strip_prefix(word))
    {
        let tail = tail.trim_start();
        let n = tail.chars().take_while(char::is_ascii_digit).count();
        if (1..=3).contains(&n) && tail[n..].starts_with(char::is_whitespace) {
            rest = &tail[n..];
        }
    }
    let rest = rest.trim_start_matches(|c: char| !c.is_alphanumeric());
    if rest.chars().any(char::is_alphabetic) && rest.len() < text.len() {
        rest.trim().to_owned()
    } else {
        text.to_owned()
    }
}

fn distinct_title(folded: &str) -> bool {
    let wide = |c: char| matches!(c as u32, 0x3040..=0x30FF | 0x3400..=0x9FFF | 0xAC00..=0xD7AF | 0x0E00..=0x0E7F);
    let weight: usize = folded
        .chars()
        .filter(|c| c.is_alphabetic())
        .map(|c| if wide(c) { 3 } else { 1 })
        .sum();
    folded.split_whitespace().count() >= 2 || weight >= 8
}

fn year_ok(a: Option<u16>, b: Option<u16>) -> Option<bool> {
    Some(a?.abs_diff(b?) <= YEAR_TOLERANCE)
}

fn valid_year(year: Option<u16>) -> Option<u16> {
    year.filter(|y| (1900..2100).contains(y))
}

/// Release year for a recording, looked up by its release id/title within the same catalog.
fn recording_year(catalog: &CatalogEvidence, recording: &RecordingEvidence) -> Option<u16> {
    let key = fold_title_for_comparison(recording.release_id.as_deref()?);
    catalog
        .releases
        .iter()
        .find(|release| fold_title_for_comparison(&release.title) == key)
        .and_then(|release| valid_year(release.year))
}

fn durations_agree(a: f64, b: f64) -> bool {
    (a - b).abs() <= DURATION_TOLERANCE_SECONDS
}

fn groups(catalog: &CatalogEvidence) -> BTreeMap<String, Vec<&RecordingEvidence>> {
    let mut groups: BTreeMap<String, Vec<&RecordingEvidence>> = BTreeMap::new();
    for recording in &catalog.recordings {
        if let Some(id) = recording
            .release_id
            .as_deref()
            .filter(|id| !id.trim().is_empty() && !variant_bracket(id))
        {
            groups
                .entry(fold_title_for_comparison(id))
                .or_default()
                .push(recording);
        }
    }
    groups
}

fn release_year(catalog: &CatalogEvidence, key: &str) -> Option<u16> {
    valid_year(
        catalog
            .releases
            .iter()
            .find(|r| fold_title_for_comparison(&r.title) == key)
            .and_then(|r| r.year),
    )
}

pub fn score_pair(seed: &CatalogEvidence, candidate: &CatalogEvidence) -> PairScore {
    let mut score = PairScore::default();
    let mut used_candidate_releases = BTreeSet::new();
    let mut covered_seed_groups = BTreeSet::new();
    let mut covered_candidate_groups = BTreeSet::new();

    // 1. Release title + year + track count.
    for release in &seed.releases {
        let Some(key) = title_key(&release.title) else {
            continue;
        };
        let found = candidate
            .releases
            .iter()
            .enumerate()
            .find(|(index, other)| {
                !used_candidate_releases.contains(index)
                    && title_key(&other.title).as_deref() == Some(key.as_str())
                    && year_ok(valid_year(release.year), valid_year(other.year)) == Some(true)
                    && match (release.track_count, other.track_count) {
                        (Some(a), Some(b)) => a.abs_diff(b) <= 1,
                        _ => true,
                    }
            });
        if let Some((index, other)) = found {
            used_candidate_releases.insert(index);
            covered_seed_groups.insert(key.clone());
            covered_candidate_groups.insert(title_key(&other.title).unwrap_or_default());
            score.strong.push(StrongMatch {
                kind: MatchKind::Release,
                distinct: distinct_title(&key),
                label: format!("release:{key}"),
            });
        }
    }

    // 2. Ordered track lists, independent of title script.
    let seed_groups = groups(seed);
    let candidate_groups = groups(candidate);
    let mut used_candidate_groups = BTreeSet::new();
    for (seed_key, seed_tracks) in &seed_groups {
        if covered_seed_groups.contains(seed_key) || seed_tracks.len() < MIN_TRACKLIST {
            continue;
        }
        let seed_year = release_year(seed, seed_key);
        for (cand_key, cand_tracks) in &candidate_groups {
            if used_candidate_groups.contains(cand_key)
                || covered_candidate_groups.contains(cand_key)
                || cand_tracks.len() != seed_tracks.len()
            {
                continue;
            }
            let years = year_ok(seed_year, release_year(candidate, cand_key));
            if years == Some(false) {
                continue;
            }
            let same = seed_tracks.iter().zip(cand_tracks).all(|(a, b)| {
                matches!((a.duration_seconds, b.duration_seconds),
                    (Some(x), Some(y)) if x > 0.0 && durations_agree(x, y))
            });
            if same {
                used_candidate_groups.insert(cand_key.clone());
                covered_seed_groups.insert(seed_key.clone());
                covered_candidate_groups.insert(cand_key.clone());
                score.strong.push(StrongMatch {
                    kind: MatchKind::TrackList,
                    distinct: true,
                    label: format!("tracklist:{seed_key}={cand_key}"),
                });
                break;
            }
        }
    }

    // 3. Single recordings, not already explained by a matched release or track list.
    let mut used_candidate_tracks = BTreeSet::new();
    let mut seen = BTreeSet::new();
    // Without any release rows on a side the years cannot be checked at all: a bare list of
    // recordings (a compilation, a "Various Artists" row) is not evidence.
    let recordings_checkable = !seed.releases.is_empty() && !candidate.releases.is_empty();
    for track in seed.recordings.iter().filter(|_| recordings_checkable) {
        if track.release_id.as_deref().is_some_and(variant_bracket) {
            continue;
        }
        let release_key = track.release_id.as_deref().map(fold_title_for_comparison);
        if release_key
            .as_ref()
            .is_some_and(|key| covered_seed_groups.contains(key))
        {
            continue;
        }
        let isrc = track.isrc.as_deref().and_then(normalize_isrc);
        let key = title_key(&track.title);
        let Some(duration) = track.duration_seconds.filter(|d| *d > 0.0) else {
            continue;
        };
        let seed_year = recording_year(seed, track);
        let found = candidate
            .recordings
            .iter()
            .enumerate()
            .find(|(index, other)| {
                if used_candidate_tracks.contains(index) {
                    return false;
                }
                if other.release_id.as_deref().is_some_and(variant_bracket) {
                    return false;
                }
                if other
                    .release_id
                    .as_deref()
                    .map(fold_title_for_comparison)
                    .is_some_and(|key| covered_candidate_groups.contains(&key))
                {
                    return false;
                }
                let same_identity = match (&isrc, other.isrc.as_deref().and_then(normalize_isrc)) {
                    (Some(a), Some(b)) if a == &b => true,
                    _ => key.is_some() && title_key(&other.title) == key,
                };
                same_identity
                    && other
                        .duration_seconds
                        .is_some_and(|d| durations_agree(duration, d))
                    && year_ok(seed_year, recording_year(candidate, other)) != Some(false)
            });
        if let Some((index, _)) = found {
            let label = key
                .clone()
                .unwrap_or_else(|| isrc.clone().unwrap_or_default());
            if seen.insert(label.clone()) {
                used_candidate_tracks.insert(index);
                score.strong.push(StrongMatch {
                    kind: MatchKind::Track,
                    distinct: isrc.is_some() || distinct_title(&label),
                    label: format!("track:{label}"),
                });
            }
        }
    }

    // Conflicts.
    let span = |catalog: &CatalogEvidence| {
        let years: Vec<u16> = catalog
            .releases
            .iter()
            .filter_map(|r| valid_year(r.year))
            .collect();
        Some((*years.iter().min()?, *years.iter().max()?))
    };
    if let (Some((s_min, s_max)), Some((c_min, c_max))) = (span(seed), span(candidate)) {
        let gap = if s_max < c_min {
            c_min - s_max
        } else {
            s_min.saturating_sub(c_max)
        };
        if gap > 15 {
            score.conflicts.push(format!("release_years_apart:{gap}y"));
        }
    }
    if let (Some(a), Some(b)) = (
        seed.country
            .as_deref()
            .map(normalize_country_token)
            .filter(|v| !v.is_empty()),
        candidate
            .country
            .as_deref()
            .map(normalize_country_token)
            .filter(|v| !v.is_empty()),
    ) {
        if a != b {
            score.conflicts.push(format!("country_mismatch:{a}!={b}"));
        }
    }
    score
}

pub fn decide(seed: &CatalogEvidence, candidates: &[&CatalogEvidence], rule: Rule) -> Decision {
    let scores: Vec<PairScore> = candidates.iter().map(|c| score_pair(seed, c)).collect();
    let mut order: Vec<usize> = (0..scores.len()).collect();
    order.sort_by_key(|i| std::cmp::Reverse(scores[*i].strong.len()));
    let Some(&top) = order.first() else {
        return Decision::NotLinked;
    };
    let n1 = scores[top].strong.len();
    let n2 = order.get(1).map_or(0, |i| scores[*i].strong.len());
    let (min, lead) = match rule {
        Rule::Flat(n) => (n as usize, 1),
        Rule::Hybrid if n1 >= 3 => (3, 1),
        Rule::Hybrid => (2, 2),
    };
    if n1 < min.max(1) || !scores[top].conflicts.is_empty() {
        return Decision::NotLinked;
    }
    // Two matches are enough only when none of them could be a coincidence of short common titles.
    if matches!(rule, Rule::Hybrid) && n1 == 2 && scores[top].strong.iter().any(|m| !m.distinct) {
        return Decision::NotLinked;
    }
    if n1 < n2 + lead {
        return Decision::Ambiguous;
    }
    Decision::Linked {
        index: top,
        matches: scores[top]
            .strong
            .iter()
            .take(6)
            .map(|m| m.label.clone())
            .collect(),
    }
}

#[cfg(test)]
mod eval;
#[cfg(test)]
mod eval_real;

#[cfg(test)]
mod ordinal_tests {
    use super::*;

    #[test]
    fn album_numbers_are_dropped_only_as_prefixes() {
        assert_eq!(strip_ordinal_prefix("17집 ambition"), "ambition");
        assert_eq!(strip_ordinal_prefix("19th hello"), "hello");
        assert_eq!(strip_ordinal_prefix("13집 'the dreams"), "the dreams");
        assert_eq!(strip_ordinal_prefix("vol. 3 night songs"), "night songs");
        assert_eq!(strip_ordinal_prefix("no. 5 night songs"), "night songs");
        // Not prefixes, bare numbers, years and ordinary words stay as they are.
        assert_eq!(strip_ordinal_prefix("1999"), "1999");
        assert_eq!(strip_ordinal_prefix("20"), "20");
        assert_eq!(strip_ordinal_prefix("1999 live"), "1999 live");
        assert_eq!(strip_ordinal_prefix("nobody knows"), "nobody knows");
        assert_eq!(strip_ordinal_prefix("volume"), "volume");
        assert_eq!(strip_ordinal_prefix("ambition 17집"), "ambition 17집");
    }
}
