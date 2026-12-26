//! Catalog-only evidence for linking artist identities automatically and safely.
pub use crate::models::{ArtistLinkingPreset, ArtistLinkingSettings, EffectiveArtistLinkingRules};
use crate::{
    artists::ArtistRef,
    recording_identity::{normalize_isrc, search_fold},
};
pub use burrata_core::catalog_artist_proof::Proof;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use url::Url;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseEvidence {
    pub title: String,
    pub year: Option<u16>,
    pub track_count: Option<u32>,
    pub single: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RecordingEvidence {
    pub title: String,
    pub duration_seconds: Option<f64>,
    pub isrc: Option<String>,
    /// Stable release identity within this catalog, when available.
    pub release_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogEvidence {
    #[serde(default)]
    pub releases: Vec<ReleaseEvidence>,
    #[serde(default)]
    pub recordings: Vec<RecordingEvidence>,
    #[serde(default)]
    pub external_urls: Vec<String>,
    #[serde(default)]
    pub country: Option<String>,
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub unique_in_anchor_search: Option<bool>,
}

impl CatalogEvidence {
    pub fn readable(&self) -> bool {
        !self.releases.is_empty() || !self.recordings.is_empty() || !self.external_urls.is_empty()
    }

    pub fn bounded(&self) -> bool {
        self.releases.len() <= 100
            && self.recordings.len() <= 100
            && self.external_urls.len() <= 64
            && self.genres.len() <= 32
            && self.country.as_ref().is_none_or(|c| c.len() <= 64)
            && self.external_urls.iter().all(|url| url.len() <= 512)
            && self.genres.iter().all(|genre| genre.len() <= 128)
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

#[derive(Debug, Clone)]
pub struct Candidate {
    pub artist: ArtistRef,
    pub name: String,
    pub is_label: bool,
    pub official_channel: bool,
    pub same_name_count_in_provider: usize,
    /// Exact provider-verified MusicBrainz alias, established by the caller.
    pub verified_alias_match: bool,
    pub catalog: Option<CatalogEvidence>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum Resolution {
    Linked {
        artist: ArtistRef,
        evidence: Proof,
    },
    Possible {
        artists: Vec<ArtistRef>,
    },
    #[serde(rename_all = "camelCase")]
    AutoLinkRemoved {
        artist: ArtistRef,
        candidates: Vec<ArtistRef>,
    },
    ContradictionAutoUnlinked {
        artist: ArtistRef,
        reasons: Vec<String>,
    },
    NotLinked,
    ManuallyUnlinked,
    ManuallyLinked {
        artist: ArtistRef,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidatePreview {
    pub artist: ArtistRef,
    pub name: String,
    pub is_label: bool,
    pub official_channel: bool,
    pub catalog_available: bool,
    pub cross_references: Vec<String>,
    pub shared_isrcs: Vec<String>,
    pub shared_releases: Vec<String>,
    pub shared_tracks: Vec<String>,
    pub unique_in_provider: bool,
    pub unique_in_musicbrainz: bool,
    pub unique_name_eligible: bool,
    pub contradiction_reasons: Vec<String>,
    pub strict: String,
    pub balanced: String,
    pub relaxed: String,
    pub custom: Option<String>,
}

fn name_key(name: &str) -> String {
    let name = name.trim();
    let name = name.strip_suffix(" - Topic").unwrap_or(name);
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

pub fn name_matches(name: &str, aliases: &[String], candidate: &str) -> bool {
    let key = name_key(candidate);
    !key.is_empty()
        && std::iter::once(name)
            .chain(aliases.iter().map(String::as_str))
            .any(|name| name_key(name) == key)
}

pub(crate) fn strip_bracketed_suffixes(raw: &str) -> String {
    let mut current = raw.trim().to_owned();
    loop {
        let trimmed = current.trim_end();
        let next = if trimmed.ends_with(')') {
            trimmed
                .rfind('(')
                .map(|idx| trimmed[..idx].trim_end().to_owned())
        } else if trimmed.ends_with(']') {
            trimmed
                .rfind('[')
                .map(|idx| trimmed[..idx].trim_end().to_owned())
        } else {
            None
        };
        match next {
            Some(prefix) if !prefix.is_empty() => current = prefix,
            _ => break,
        }
    }
    current
}

pub(crate) fn fold_title_for_comparison(raw: &str) -> String {
    search_fold(&strip_bracketed_suffixes(raw))
}

fn numbered_suffix(word: &str) -> bool {
    !word.is_empty()
        && (word.bytes().all(|c| c.is_ascii_digit())
            || word.bytes().all(|c| b"ivxlcdm".contains(&c)))
}

fn is_generic_title(folded: &str, name: &str, aliases: &[String], is_recording: bool) -> bool {
    const GENERIC: &[&str] = &[
        "intro",
        "outro",
        "interlude",
        "live",
        "live album",
        "remix",
        "remixes",
        "greatest hits",
        "best of",
        "the best of",
        "grandes exitos",
        "lo mejor",
        "collection",
        "untitled",
        "demo",
        "demos",
        "single",
        "singles",
        "ep",
        "album",
        "track",
        "bonus",
        "bonus track",
        "hidden track",
        "instrumental",
        "self titled",
        "eponymous",
        "mixtape",
        "mixtapes",
        "compilation",
        "anthology",
        "skit",
        "prelude",
        "reprise",
    ];
    if folded.is_empty() || name_matches(name, aliases, folded) {
        return true;
    }
    if GENERIC.iter().any(|stem| {
        folded == *stem
            || folded
                .strip_prefix(*stem)
                .and_then(|suffix| suffix.strip_prefix(' '))
                .is_some_and(|suffix| {
                    suffix.split_whitespace().all(|word| {
                        numbered_suffix(word)
                            || matches!(word, "vol" | "volume" | "part" | "pt" | "collection")
                    })
                })
    }) {
        return true;
    }
    is_recording
        && ["track ", "untitled "]
            .iter()
            .any(|stem| folded.strip_prefix(*stem).is_some_and(numbered_suffix))
}

pub fn distinctive_title(
    raw: &str,
    artist_name: &str,
    aliases: &[String],
    min_words: u8,
    min_letters: u8,
    is_recording: bool,
) -> Option<String> {
    let folded = fold_title_for_comparison(raw);
    if is_generic_title(&folded, artist_name, aliases, is_recording) {
        return None;
    }
    let words = folded.split_whitespace().count();
    let letters = folded.chars().filter(|c| c.is_alphabetic()).count();
    if min_words <= 1 && min_letters <= 1 {
        return (!folded.is_empty()).then_some(folded);
    }
    (words >= min_words as usize || letters >= min_letters as usize).then_some(folded)
}

fn eligible_release(title: &str, name: &str, aliases: &[String]) -> bool {
    distinctive_title(title, name, aliases, 2, 6, false).is_some()
}

fn eligible_recording(title: &str, name: &str, aliases: &[String]) -> bool {
    distinctive_title(title, name, aliases, 2, 6, true).is_some()
}

fn common_artist_word(folded_bare_name: &str) -> bool {
    matches!(
        folded_bare_name,
        "mono"
            | "air"
            | "low"
            | "love"
            | "live"
            | "solo"
            | "echo"
            | "blue"
            | "red"
            | "gold"
            | "muse"
            | "tool"
            | "kiss"
            | "cake"
            | "rain"
            | "star"
            | "time"
            | "luna"
            | "alba"
            | "sole"
            | "blur"
            | "pulp"
            | "bush"
            | "rush"
            | "yes"
            | "war"
            | "who"
            | "jam"
            | "fox"
            | "sun"
            | "sky"
            | "sea"
            | "ice"
            | "fire"
            | "wind"
            | "snow"
            | "moon"
            | "nova"
            | "zero"
            | "one"
            | "two"
            | "six"
            | "ten"
            | "pop"
            | "rock"
            | "jazz"
            | "soul"
            | "funk"
            | "folk"
            | "punk"
            | "dub"
            | "trap"
            | "bass"
            | "beat"
            | "beats"
            | "club"
            | "dj"
            | "mc"
            | "band"
            | "group"
            | "music"
            | "sound"
            | "sounds"
            | "audio"
            | "artist"
            | "singer"
            | "remix"
            | "demo"
            | "album"
            | "track"
            | "single"
            | "mix"
            | "era"
            | "icon"
            | "halo"
            | "aura"
            | "prism"
            | "pulse"
            | "void"
            | "ash"
            | "dust"
            | "mist"
            | "dawn"
            | "dusk"
    )
}

pub fn unique_name_eligible(name: &str, min_words: u8, min_letters: u8) -> bool {
    let bare = name_key(name);
    if bare.is_empty() || common_artist_word(&bare) {
        return false;
    }
    let words = bare.split_whitespace().count();
    let letters = bare.chars().filter(|c| c.is_alphabetic()).count();
    words >= min_words as usize || letters >= min_letters as usize
}

pub fn canonical_external_url(raw: &str) -> Option<String> {
    let Ok(url) = Url::parse(raw.trim()) else {
        return None;
    };
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host).to_owned();
    let path = url.path().trim_end_matches('/');
    if host == "discogs.com" {
        if let Some(id) = path
            .strip_prefix("/artist/")
            .and_then(|rest| rest.split('-').next())
        {
            if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) {
                return Some(format!("discogs:artist:{id}"));
            }
        }
    }
    if host == "musicbrainz.org" {
        if let Some(id) = path.strip_prefix("/artist/") {
            return Some(format!("musicbrainz:artist:{id}"));
        }
    }
    if host == "open.spotify.com" {
        if let Some(id) = path.strip_prefix("/artist/") {
            return Some(format!("spotify:artist:{id}"));
        }
    }
    if host == "music.youtube.com" || host == "youtube.com" {
        if let Some(id) = path.strip_prefix("/channel/") {
            return Some(format!("youtube-music:channel:{id}"));
        }
    }
    if host.ends_with(".bandcamp.com") && host != "daily.bandcamp.com" {
        return Some(format!("https://{host}"));
    }
    if matches!(
        host.as_str(),
        "tracks.monochrome.st" | "monochrome.tf" | "monochrome.samidy.com"
    ) {
        if let Some(id) = path.strip_prefix("/artists/") {
            return Some(format!("monochrome:artist:{id}"));
        }
    }
    Some(format!("https://{host}{path}"))
}

// A MusicBrainz YouTube upload channel and its YouTube Music catalog artist
// may have different IDs. Use valid catalog URLs when the artist has supplied
// them, while retaining general channel links as evidence for the same ID.
pub fn artist_reference_urls<'a>(
    urls: &'a [String],
    source_provider: Option<&str>,
    target_provider: &str,
) -> impl Iterator<Item = &'a str> {
    let mut native_ids = BTreeSet::new();
    if source_provider == Some("musicbrainz") && target_provider == "youtube-music" {
        native_ids.extend(urls.iter().filter_map(|raw| {
            let url = Url::parse(raw.trim()).ok()?;
            if url.scheme() != "https"
                || url.host_str() != Some("music.youtube.com")
                || !url.username().is_empty()
                || url.password().is_some()
                || url.port().is_some()
            {
                return None;
            }
            let id = url.path().trim_end_matches('/').strip_prefix("/channel/")?;
            crate::youtube_music::catalog::valid_artist_id(id).then(|| id.to_owned())
        }));
    }
    urls.iter().map(String::as_str).filter(move |raw| {
        native_ids.is_empty()
            || canonical_external_url(raw).is_none_or(|key| {
                key.strip_prefix("youtube-music:channel:")
                    .is_none_or(|id| native_ids.contains(id))
            })
    })
}

fn artist_canonical_key(artist: &ArtistRef) -> Option<String> {
    if artist.id.is_empty() {
        return None;
    }
    match artist.provider.as_str() {
        "discogs" => Some(format!("discogs:artist:{}", artist.id)),
        "musicbrainz" => Some(format!(
            "musicbrainz:artist:{}",
            artist.id.to_ascii_lowercase()
        )),
        "spotify" => Some(format!("spotify:artist:{}", artist.id)),
        "youtube-music" => Some(format!("youtube-music:channel:{}", artist.id)),
        "monochrome" => Some(format!(
            "monochrome:artist:{}",
            artist.id.to_ascii_lowercase()
        )),
        "bandcamp" => canonical_external_url(&artist.id),
        _ => None,
    }
}

/// The seed artist's own links name this candidate, or the candidate's links name the seed
/// artist. Such a reference is evidence (proof X) whatever script either name is written in.
fn directly_referenced(
    seed_artist: Option<&ArtistRef>,
    seed: &CatalogEvidence,
    candidate: &Candidate,
) -> bool {
    if let Some(cand_key) = artist_canonical_key(&candidate.artist) {
        let seeded = artist_reference_urls(
            &seed.external_urls,
            seed_artist.map(|artist| artist.provider.as_str()),
            &candidate.artist.provider,
        )
        .filter_map(canonical_external_url)
        .any(|url| url == cand_key);
        if seeded {
            return true;
        }
    }
    match (
        seed_artist.and_then(artist_canonical_key),
        candidate.catalog.as_ref(),
    ) {
        (Some(anchor), Some(cat)) => cat
            .external_urls
            .iter()
            .filter_map(|url| canonical_external_url(url))
            .any(|url| url == anchor),
        _ => false,
    }
}

/// A MusicBrainz relation may name a candidate whose display name is a transliteration of the
/// artist (not a vetted alias). That is accepted only across scripts ("조용필" and "Yong Pil
/// Cho"); two names in one script must still match, as the evidence rule requires.
fn referenced_in_another_script(
    name: &str,
    seed_artist: Option<&ArtistRef>,
    candidate: &Candidate,
) -> bool {
    seed_artist.is_some_and(|artist| artist.provider == "musicbrainz")
        && matches!(
            (name_script(name), name_script(&candidate.name)),
            (Some(a), Some(b)) if a != b
        )
}

/// Proof X that rests on a direct reference between the two artists (not on an official channel
/// whose releases happen to overlap).
fn is_direct_reference_proof(proof: &Proof, candidate: &Candidate) -> bool {
    matches!(proof, Proof::X { sources }
        if sources.iter().any(|source| !source.starts_with("official-channel:"))
            && !candidate.is_label)
}

fn cross_reference_sources(
    name: &str,
    aliases: &[String],
    seed_artist: Option<&ArtistRef>,
    seed: &CatalogEvidence,
    candidate: &Candidate,
    candidate_shared_releases_r2: usize,
) -> Vec<String> {
    let mut hits = BTreeSet::new();
    let seed_urls = artist_reference_urls(
        &seed.external_urls,
        seed_artist.map(|artist| artist.provider.as_str()),
        &candidate.artist.provider,
    )
    .filter_map(canonical_external_url)
    .collect::<BTreeSet<_>>();
    let cand_urls = candidate
        .catalog
        .as_ref()
        .map(|cat| {
            cat.external_urls
                .iter()
                .filter_map(|u| canonical_external_url(u))
                .collect::<BTreeSet<_>>()
        })
        .unwrap_or_default();
    if let Some(cand_key) = artist_canonical_key(&candidate.artist) {
        if seed_urls.contains(&cand_key) {
            hits.insert(cand_key);
        }
    }
    if let Some(anchor) = seed_artist.and_then(artist_canonical_key) {
        if cand_urls.contains(&anchor) {
            hits.insert(anchor);
        }
    }
    for shared_url in seed_urls.intersection(&cand_urls) {
        hits.insert(shared_url.clone());
    }
    if candidate.official_channel
        && (candidate.verified_alias_match || name_matches(name, aliases, &candidate.name))
        && candidate_shared_releases_r2 >= 2
    {
        hits.insert(format!("official-channel:{}", candidate.artist.id));
    }
    hits.into_iter().take(4).collect()
}

pub(crate) fn normalize_country_token(raw: &str) -> String {
    match search_fold(raw).as_str() {
        "es" | "esp" | "spain" | "espana" => "es".into(),
        "us" | "usa" | "united states" | "united states of america" => "us".into(),
        "uk" | "gb" | "gbr" | "united kingdom" | "great britain" | "england" => "gb".into(),
        "jp" | "jpn" | "japan" => "jp".into(),
        "de" | "deu" | "germany" => "de".into(),
        "fr" | "fra" | "france" => "fr".into(),
        "it" | "ita" | "italy" => "it".into(),
        "br" | "bra" | "brazil" => "br".into(),
        "ca" | "can" | "canada" => "ca".into(),
        "mx" | "mex" | "mexico" => "mx".into(),
        "ar" | "arg" | "argentina" => "ar".into(),
        "se" | "swe" | "sweden" => "se".into(),
        other => other.to_owned(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextScript {
    Latin,
    Cyrillic,
    Arabic,
    Greek,
    Hebrew,
    Cjk,
    Hangul,
}

pub(crate) fn script_index(ch: char) -> Option<usize> {
    let code = ch as u32;
    if matches!(code, 0x0041..=0x024F | 0x1E00..=0x1EFF) {
        Some(0)
    } else if matches!(code, 0x0400..=0x04FF | 0x0500..=0x052F) {
        Some(1)
    } else if matches!(code, 0x0600..=0x06FF | 0x0750..=0x077F) {
        Some(2)
    } else if matches!(code, 0x0370..=0x03FF) {
        Some(3)
    } else if matches!(code, 0x0590..=0x05FF) {
        Some(4)
    } else if matches!(code, 0x3040..=0x30FF | 0x4E00..=0x9FFF | 0x3400..=0x4DBF) {
        Some(5)
    } else if matches!(code, 0xAC00..=0xD7AF | 0x1100..=0x11FF) {
        Some(6)
    } else {
        None
    }
}

/// Script of a name: the one script its letters use, when they all use the same one.
fn name_script(name: &str) -> Option<usize> {
    let mut found = None;
    for idx in name.chars().filter(|c| c.is_alphabetic()).map(script_index) {
        match (found, idx?) {
            (None, idx) => found = Some(idx),
            (Some(a), b) if a != b => return None,
            _ => {}
        }
    }
    found
}

fn dominant_script(catalog: &CatalogEvidence) -> Option<TextScript> {
    let mut counts = [0usize; 7];
    let texts = catalog
        .releases
        .iter()
        .map(|r| r.title.as_str())
        .chain(catalog.recordings.iter().map(|t| t.title.as_str()));
    for text in texts {
        for ch in text.chars() {
            if !ch.is_alphabetic() {
                continue;
            }
            let idx = script_index(ch);
            if let Some(idx) = idx {
                counts[idx] += 1;
            }
        }
    }
    let total: usize = counts.iter().sum();
    if total < 4 {
        return None;
    }
    let (best_idx, &best_count) = counts.iter().enumerate().max_by_key(|(_, c)| *c)?;
    if best_count * 10 < total * 7 {
        return None;
    }
    Some(match best_idx {
        0 => TextScript::Latin,
        1 => TextScript::Cyrillic,
        2 => TextScript::Arabic,
        3 => TextScript::Greek,
        4 => TextScript::Hebrew,
        5 => TextScript::Cjk,
        _ => TextScript::Hangul,
    })
}

fn shared_title_counts(
    name: &str,
    aliases: &[String],
    seed: &CatalogEvidence,
    candidate: &CatalogEvidence,
    (release_words, release_letters): (u8, u8),
    (track_words, track_letters): (u8, u8),
) -> (Vec<String>, Vec<String>, Vec<String>) {
    let seed_isrcs = seed
        .recordings
        .iter()
        .filter_map(|track| track.isrc.as_deref().and_then(normalize_isrc))
        .collect::<BTreeSet<_>>();
    let cand_isrcs = candidate
        .recordings
        .iter()
        .filter_map(|track| track.isrc.as_deref().and_then(normalize_isrc))
        .collect::<BTreeSet<_>>();
    let shared_isrcs = seed_isrcs
        .intersection(&cand_isrcs)
        .take(3)
        .cloned()
        .collect::<Vec<_>>();

    let seed_releases = seed
        .releases
        .iter()
        .filter_map(|release| {
            distinctive_title(
                &release.title,
                name,
                aliases,
                release_words,
                release_letters,
                false,
            )
        })
        .collect::<BTreeSet<_>>();
    let cand_releases = candidate
        .releases
        .iter()
        .filter_map(|release| {
            distinctive_title(
                &release.title,
                name,
                aliases,
                release_words,
                release_letters,
                false,
            )
        })
        .collect::<BTreeSet<_>>();
    let shared_releases = seed_releases
        .intersection(&cand_releases)
        .take(5)
        .cloned()
        .collect::<Vec<_>>();

    let seed_tracks = seed
        .recordings
        .iter()
        .filter_map(|track| {
            distinctive_title(
                &track.title,
                name,
                aliases,
                track_words,
                track_letters,
                true,
            )
        })
        .collect::<BTreeSet<_>>();
    let cand_tracks = candidate
        .recordings
        .iter()
        .filter_map(|track| {
            distinctive_title(
                &track.title,
                name,
                aliases,
                track_words,
                track_letters,
                true,
            )
        })
        .collect::<BTreeSet<_>>();
    let shared_tracks = seed_tracks
        .intersection(&cand_tracks)
        .take(8)
        .cloned()
        .collect::<Vec<_>>();

    (shared_isrcs, shared_releases, shared_tracks)
}

pub fn contradiction_signals(
    name: &str,
    aliases: &[String],
    seed: &CatalogEvidence,
    candidate: &CatalogEvidence,
    cross_refs: &[String],
) -> Vec<String> {
    if !cross_refs.is_empty()
        || seed.releases.is_empty() && seed.recordings.is_empty()
        || candidate.releases.is_empty() && candidate.recordings.is_empty()
    {
        return Vec::new();
    }
    let (isrcs, _, _) = shared_title_counts(name, aliases, seed, candidate, (1, 1), (1, 1));
    let titles = |catalog: &CatalogEvidence| {
        catalog
            .releases
            .iter()
            .map(|row| row.title.as_str())
            .chain(catalog.recordings.iter().map(|row| row.title.as_str()))
            .map(|title| search_fold(&strip_bracketed_suffixes(title)))
            .filter(|title| !title.is_empty())
            .collect::<BTreeSet<_>>()
    };
    if !isrcs.is_empty() || !titles(seed).is_disjoint(&titles(candidate)) {
        return Vec::new();
    }

    let mut reasons = Vec::new();
    let seed_years = seed
        .releases
        .iter()
        .filter_map(|r| r.year)
        .filter(|y| *y > 1900 && *y < 2100)
        .collect::<Vec<_>>();
    let cand_years = candidate
        .releases
        .iter()
        .filter_map(|r| r.year)
        .filter(|y| *y > 1900 && *y < 2100)
        .collect::<Vec<_>>();
    if let (Some(&s_min), Some(&s_max), Some(&c_min), Some(&c_max)) = (
        seed_years.iter().min(),
        seed_years.iter().max(),
        cand_years.iter().min(),
        cand_years.iter().max(),
    ) {
        let gap = if s_max < c_min {
            c_min - s_max
        } else if c_max < s_min {
            s_min - c_max
        } else {
            0
        };
        if gap > 15 {
            reasons.push(format!("release_years_apart:{gap}y"));
        }
    }

    if let (Some(s_country), Some(c_country)) = (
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
        if s_country != c_country {
            reasons.push(format!("country_mismatch:{s_country}!={c_country}"));
        }
    }

    if let (Some(s_script), Some(c_script)) = (dominant_script(seed), dominant_script(candidate)) {
        if s_script != c_script {
            reasons.push(format!("script_mismatch:{s_script:?}!={c_script:?}"));
        }
    }

    let genre_tokens = |values: &[String]| -> BTreeSet<String> {
        values
            .iter()
            .map(|g| search_fold(g))
            .filter(|g| g.len() >= 2)
            .collect()
    };
    let s_genres = genre_tokens(&seed.genres);
    let c_genres = genre_tokens(&candidate.genres);
    if !s_genres.is_empty() && !c_genres.is_empty() && s_genres.is_disjoint(&c_genres) {
        reasons.push("genres_disjoint".into());
    }

    reasons
}

fn corroborate_candidate(
    name: &str,
    aliases: &[String],
    seed_artist: Option<&ArtistRef>,
    seed: &CatalogEvidence,
    candidate: &Candidate,
    same_name_count: usize,
    rules: EffectiveArtistLinkingRules,
) -> (Option<Proof>, Vec<String>) {
    let Some(cat) = candidate.catalog.as_ref() else {
        // Still allow direct X link when seed explicitly cross-references candidate.artist!
        let cross_refs = cross_reference_sources(name, aliases, seed_artist, seed, candidate, 0);
        if !cross_refs.is_empty() {
            return (
                Some(Proof::X {
                    sources: cross_refs,
                }),
                Vec::new(),
            );
        }
        return (None, Vec::new());
    };
    let (isrcs, releases, tracks) = shared_title_counts(
        name,
        aliases,
        seed,
        cat,
        rules.release_title_minima,
        rules.track_title_minima,
    );
    let (_, strict_releases_for_topic, _) =
        shared_title_counts(name, aliases, seed, cat, (2, 6), (2, 6));
    let cross_refs = cross_reference_sources(
        name,
        aliases,
        seed_artist,
        seed,
        candidate,
        strict_releases_for_topic.len(),
    );
    if !cross_refs.is_empty() {
        return (
            Some(Proof::X {
                sources: cross_refs,
            }),
            Vec::new(),
        );
    }
    if !isrcs.is_empty() {
        return (Some(Proof::I { isrcs }), Vec::new());
    }
    let min_releases = if candidate.verified_alias_match {
        rules.min_shared_releases.max(2)
    } else {
        rules.min_shared_releases
    };
    let min_tracks = if candidate.verified_alias_match {
        rules.min_shared_tracks.max(3)
    } else {
        rules.min_shared_tracks
    };
    if rules.min_shared_releases > 0 && releases.len() >= min_releases as usize {
        let proof = if releases.len() >= 2 {
            Proof::R2 {
                releases: releases.into_iter().take(2).collect(),
            }
        } else {
            Proof::R1 {
                releases: releases.into_iter().take(1).collect(),
            }
        };
        return (Some(proof), Vec::new());
    }
    if rules.min_shared_tracks > 0 && tracks.len() >= min_tracks as usize {
        let proof = if tracks.len() >= 3 {
            Proof::T3 {
                recordings: tracks.into_iter().take(3).collect(),
            }
        } else {
            Proof::T2 {
                recordings: tracks.into_iter().take(2).collect(),
            }
        };
        return (Some(proof), Vec::new());
    }
    if candidate.verified_alias_match {
        return (None, Vec::new());
    }
    let contradictions = if rules.auto_unlink_on_contradiction {
        contradiction_signals(name, aliases, seed, cat, &[])
    } else {
        Vec::new()
    };
    if !contradictions.is_empty() {
        return (None, contradictions);
    }
    if rules.allow_unique_name
        && same_name_count == 1
        && seed.unique_in_anchor_search == Some(true)
        && unique_name_eligible(name, rules.unique_min_words, rules.unique_min_letters)
        && name_matches(name, &[], &candidate.name)
    {
        return (
            Some(Proof::U {
                reason: "unique_name_and_mb_anchor".into(),
            }),
            Vec::new(),
        );
    }
    (None, Vec::new())
}

pub fn corroborate(
    name: &str,
    aliases: &[String],
    seed: &CatalogEvidence,
    candidate: &CatalogEvidence,
) -> Option<Proof> {
    let wrapped = Candidate {
        name: name.to_owned(),
        catalog: Some(candidate.clone()),
        artist: ArtistRef {
            provider: String::new(),
            id: String::new(),
        },
        is_label: false,
        official_channel: false,
        same_name_count_in_provider: 0,
        verified_alias_match: false,
    };
    corroborate_candidate(
        name,
        aliases,
        None,
        seed,
        &wrapped,
        0,
        ArtistLinkingSettings::default().effective_rules(),
    )
    .0
}

pub fn resolve(
    name: &str,
    aliases: &[String],
    provider: &str,
    tier_one_readable: bool,
    manually_unlinked: bool,
    seed: &CatalogEvidence,
    candidates: &[Candidate],
) -> Resolution {
    resolve_with_settings(
        name,
        aliases,
        None,
        provider,
        tier_one_readable,
        manually_unlinked,
        seed,
        candidates,
        &ArtistLinkingSettings::default(),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn resolve_with_settings(
    name: &str,
    aliases: &[String],
    seed_artist: Option<&ArtistRef>,
    provider: &str,
    tier_one_readable: bool,
    manually_unlinked: bool,
    seed: &CatalogEvidence,
    candidates: &[Candidate],
    settings: &ArtistLinkingSettings,
) -> Resolution {
    if manually_unlinked {
        return Resolution::ManuallyUnlinked;
    }
    if !tier_one_readable {
        return Resolution::NotLinked;
    }
    let rules = settings.effective_rules();
    let mut possible = Vec::new();
    let mut seen = BTreeSet::new();
    let mut matching_rows = Vec::new();
    for candidate in candidates.iter() {
        if candidate.is_label
            || candidate.artist.provider != provider
            || candidate.artist.id.is_empty()
            || (!candidate.verified_alias_match
                && !name_matches(name, &[], &candidate.name)
                && !(directly_referenced(seed_artist, seed, candidate)
                    && referenced_in_another_script(name, seed_artist, candidate)))
            || !seen.insert(&candidate.artist.id)
        {
            continue;
        }
        possible.push(candidate.artist.clone());
        matching_rows.push(candidate);
    }
    let roster_same_name_count = matching_rows
        .iter()
        .map(|row| row.same_name_count_in_provider)
        .max()
        .unwrap_or(0)
        .max(matching_rows.len());

    let mut qualified = Vec::new();
    let mut contradicted: Vec<(ArtistRef, Vec<String>)> = Vec::new();
    let mut complete = true;
    for candidate in &matching_rows {
        let (proof, reasons) = corroborate_candidate(
            name,
            aliases,
            seed_artist,
            seed,
            candidate,
            roster_same_name_count,
            rules,
        );
        if candidate.catalog.is_none() && proof.is_none() {
            complete = false;
        }
        if let Some(evidence) = proof {
            qualified.push((candidate.artist.clone(), evidence));
        } else if !reasons.is_empty() {
            contradicted.push((candidate.artist.clone(), reasons));
        }
    }

    // A direct reference between the artists decides the link by itself: another same-name
    // candidate whose catalog could not be read in time does not undo it. Two directly referenced
    // candidates stay ambiguous (`qualified.len() == 1` is required).
    let direct = qualified.len() == 1
        && matching_rows
            .iter()
            .find(|row| row.artist == qualified[0].0)
            .is_some_and(|row| is_direct_reference_proof(&qualified[0].1, row));
    if (complete || direct) && qualified.len() == 1 {
        let (artist, evidence) = qualified.pop().expect("one qualified artist");
        return Resolution::Linked { artist, evidence };
    }
    if qualified.is_empty() && rules.allow_name_independent && !manually_unlinked {
        // Name-independent pass over every readable, non-label candidate of this provider,
        // including rows whose names differ from the seed (other script, no alias).
        let pool: Vec<&Candidate> = candidates
            .iter()
            .filter(|c| {
                !c.is_label
                    && c.artist.provider == provider
                    && !c.artist.id.is_empty()
                    && c.catalog.is_some()
            })
            .collect();
        let catalogs: Vec<&CatalogEvidence> =
            pool.iter().filter_map(|c| c.catalog.as_ref()).collect();
        if pool.len() == catalogs.len() {
            if let crate::catalog_artist_matching::Decision::Linked { index, matches } =
                crate::catalog_artist_matching::decide(
                    seed,
                    &catalogs,
                    crate::catalog_artist_matching::Rule::Hybrid,
                )
            {
                return Resolution::Linked {
                    artist: pool[index].artist.clone(),
                    evidence: Proof::M { matches },
                };
            }
        }
    }
    if qualified.len() >= 2 {
        return Resolution::Possible {
            artists: qualified.into_iter().map(|(artist, _)| artist).collect(),
        };
    }
    if !complete {
        return Resolution::Possible { artists: possible };
    }
    if let Some((artist, reasons)) = contradicted.into_iter().next() {
        return Resolution::ContradictionAutoUnlinked { artist, reasons };
    }
    if !possible.is_empty() {
        Resolution::Possible { artists: possible }
    } else {
        Resolution::NotLinked
    }
}

pub fn preview_candidates(
    name: &str,
    aliases: &[String],
    seed_artist: Option<&ArtistRef>,
    provider: &str,
    seed: &CatalogEvidence,
    candidates: &[Candidate],
    custom_settings: Option<&ArtistLinkingSettings>,
) -> Vec<CandidatePreview> {
    let mut seen = BTreeSet::new();
    let matching_rows = candidates
        .iter()
        .filter(|candidate| seen.insert(candidate.artist.id.clone()))
        .collect::<Vec<_>>();
    let same_name_count = matching_rows
        .iter()
        .map(|row| row.same_name_count_in_provider)
        .max()
        .unwrap_or(0)
        .max(
            matching_rows
                .iter()
                .filter(|row| name_matches(name, &[], &row.name))
                .count(),
        );

    let decide = |settings: &ArtistLinkingSettings| {
        let res = resolve_with_settings(
            name,
            aliases,
            seed_artist,
            provider,
            seed.readable(),
            false,
            seed,
            candidates,
            settings,
        );
        match res {
            Resolution::Linked { artist, evidence } => {
                BTreeMap::from([(artist.id, format!("link:{}", evidence.kind_code()))])
            }
            Resolution::ContradictionAutoUnlinked { artist, .. } => {
                BTreeMap::from([(artist.id, "auto_unlink_contradiction".into())])
            }
            Resolution::Possible { .. }
            | Resolution::NotLinked
            | Resolution::AutoLinkRemoved { .. } => BTreeMap::new(),
            Resolution::ManuallyUnlinked | Resolution::ManuallyLinked { .. } => BTreeMap::new(),
        }
    };
    let strict_map = decide(&ArtistLinkingSettings::for_preset(
        ArtistLinkingPreset::Strict,
    ));
    let balanced_map = decide(&ArtistLinkingSettings::for_preset(
        ArtistLinkingPreset::Balanced,
    ));
    let relaxed_map = decide(&ArtistLinkingSettings::for_preset(
        ArtistLinkingPreset::Relaxed,
    ));
    let custom_map = custom_settings.map(decide);

    matching_rows
        .into_iter()
        .map(|candidate| {
            let empty_cat = CatalogEvidence::default();
            let cat = candidate.catalog.as_ref().unwrap_or(&empty_cat);
            let (isrcs, releases, tracks) =
                shared_title_counts(name, aliases, seed, cat, (1, 1), (1, 1));
            let cross_refs = cross_reference_sources(
                name,
                aliases,
                seed_artist,
                seed,
                candidate,
                releases
                    .iter()
                    .filter(|title| eligible_release(title, name, aliases))
                    .count(),
            );
            let contradictions = contradiction_signals(name, aliases, seed, cat, &cross_refs);
            CandidatePreview {
                artist: candidate.artist.clone(),
                name: candidate.name.clone(),
                is_label: candidate.is_label,
                official_channel: candidate.official_channel,
                catalog_available: candidate.catalog.is_some(),
                cross_references: cross_refs,
                shared_isrcs: isrcs,
                shared_releases: releases,
                shared_tracks: tracks,
                unique_in_provider: same_name_count == 1
                    && name_matches(name, &[], &candidate.name),
                unique_in_musicbrainz: seed.unique_in_anchor_search == Some(true),
                unique_name_eligible: unique_name_eligible(name, 2, 8),
                contradiction_reasons: contradictions,
                strict: strict_map
                    .get(&candidate.artist.id)
                    .cloned()
                    .unwrap_or_else(|| "unlinked".into()),
                balanced: balanced_map
                    .get(&candidate.artist.id)
                    .cloned()
                    .unwrap_or_else(|| "unlinked".into()),
                relaxed: relaxed_map
                    .get(&candidate.artist.id)
                    .cloned()
                    .unwrap_or_else(|| "unlinked".into()),
                custom: custom_map.as_ref().map(|map| {
                    map.get(&candidate.artist.id)
                        .cloned()
                        .unwrap_or_else(|| "unlinked".into())
                }),
            }
        })
        .collect()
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
            official_channel: false,
            same_name_count_in_provider: 0,
            verified_alias_match: false,
            catalog: Some(CatalogEvidence {
                releases,
                recordings: vec![],
                ..CatalogEvidence::default()
            }),
        }
    }

    fn resolve_fixture(name: &str, seed: &CatalogEvidence, candidates: &[Candidate]) -> Resolution {
        resolve(name, &[], "youtube-music", true, false, seed, candidates)
    }

    #[test]
    fn musicbrainz_prefers_direct_youtube_music_channel_evidence() {
        let anchor = ArtistRef {
            provider: "musicbrainz".into(),
            id: "a7f7df4a-77d8-4f12-8acd-5c60c93f4de8".into(),
        };
        let upload = "UCjAFg9QWPzjRgFI7RpLVu_A";
        let music = "UCfWELfxrSN1ryuNWZtXqR3g";
        let mut upload_candidate = candidate(upload, "Ryuichi Sakamoto", vec![]);
        upload_candidate.verified_alias_match = true;
        let mut music_candidate = candidate(music, "Ryuichi Sakamoto", vec![]);
        music_candidate.verified_alias_match = true;
        let candidates = [upload_candidate, music_candidate];
        let mut seed = CatalogEvidence {
            external_urls: vec![
                format!(" http://www.youtube.com/channel/{upload} "),
                format!(" https://music.youtube.com/channel/{music} "),
            ],
            ..CatalogEvidence::default()
        };
        let resolve = |seed: &CatalogEvidence| {
            resolve_with_settings(
                "坂本龍一",
                &["Ryūichi Sakamoto".into()],
                Some(&anchor),
                "youtube-music",
                true,
                false,
                seed,
                &candidates,
                &ArtistLinkingSettings::default(),
            )
        };
        assert_eq!(
            artist_reference_urls(&seed.external_urls, Some("musicbrainz"), "youtube-music")
                .collect::<Vec<_>>(),
            vec![seed.external_urls[1].as_str()]
        );
        assert!(matches!(
            resolve(&seed),
            Resolution::Linked { artist, evidence: Proof::X { .. } } if artist.id == music
        ));

        seed.external_urls
            .push(format!("https://www.youtube.com/channel/{music}"));
        assert_eq!(
            artist_reference_urls(&seed.external_urls, Some("musicbrainz"), "youtube-music")
                .count(),
            2
        );
        seed.external_urls
            .push(format!("https://music.youtube.com/channel/{upload}"));
        assert_eq!(
            artist_reference_urls(&seed.external_urls, Some("musicbrainz"), "youtube-music")
                .count(),
            4
        );
        assert!(matches!(resolve(&seed), Resolution::Possible { .. }));

        seed.external_urls.truncate(1);
        assert!(matches!(
            resolve(&seed),
            Resolution::Linked { artist, evidence: Proof::X { .. } } if artist.id == upload
        ));
    }

    #[test]
    fn strict_preset_preserves_multi_release_and_no_unique_name_rules() {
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
        let strict = ArtistLinkingSettings::for_preset(ArtistLinkingPreset::Strict);
        assert!(matches!(
            resolve_with_settings(
                "Nipsey Hussle",
                &[],
                None,
                "youtube-music",
                true,
                false,
                &seed,
                &[
                    candidate("real", "Nipsey Hussle", nipsey()),
                    candidate("namesake", "Nipsey Hussle", one)
                ],
                &strict
            ),
            Resolution::Linked { artist, evidence: Proof::R2 { .. } } if artist.id == "real"
        ));
        assert!(matches!(
            resolve_with_settings(
                "Nipsey Hussle",
                &[],
                None,
                "youtube-music",
                true,
                false,
                &seed,
                &[candidate(
                    "one",
                    "Nipsey Hussle",
                    vec![release("Crenshaw", 2013, 21)]
                )],
                &strict
            ),
            Resolution::Possible { .. }
        ));
    }

    #[test]
    fn balanced_r1_and_t2_link_without_year_or_duration_and_strip_brackets() {
        let seed = CatalogEvidence {
            releases: vec![release("Padre Coraje (Remastered 2020)", 2020, 12)],
            recordings: vec![
                RecordingEvidence {
                    title: "La Reina Blanca (grabado en directo)".into(),
                    duration_seconds: None,
                    isrc: None,
                    release_id: None,
                },
                RecordingEvidence {
                    title: "Atardecer en Cádiz [Deluxe]".into(),
                    duration_seconds: None,
                    isrc: None,
                    release_id: None,
                },
            ],
            ..CatalogEvidence::default()
        };
        let r1_match = candidate(
            "ytm-1",
            "Javier Ruibal",
            vec![release("Padre Coraje", 1998, 10)],
        );
        assert!(matches!(
            resolve_fixture("Javier Ruibal", &seed, &[r1_match]),
            Resolution::Linked { artist, evidence: Proof::R1 { .. } } if artist.id == "ytm-1"
        ));

        let t2_seed = CatalogEvidence {
            recordings: seed.recordings.clone(),
            ..CatalogEvidence::default()
        };
        let mut t2_cand = candidate("bc-1", "Javier Ruibal", vec![]);
        t2_cand.catalog.as_mut().unwrap().recordings = vec![
            RecordingEvidence {
                title: "La Reina Blanca".into(),
                ..RecordingEvidence::default()
            },
            RecordingEvidence {
                title: "Atardecer en Cadiz".into(),
                ..RecordingEvidence::default()
            },
        ];
        assert!(matches!(
            resolve_with_settings(
                "Javier Ruibal",
                &[],
                None,
                "bandcamp",
                true,
                false,
                &t2_seed,
                &[Candidate {
                    artist: ArtistRef {
                        provider: "bandcamp".into(),
                        id: "https://javierruibal.bandcamp.com".into()
                    },
                    ..t2_cand
                }],
                &ArtistLinkingSettings::default()
            ),
            Resolution::Linked {
                evidence: Proof::T2 { .. },
                ..
            }
        ));
    }

    #[test]
    fn u_links_unique_names_even_with_zero_overlap_and_blocks_generic_or_ambiguous() {
        let seed = CatalogEvidence {
            releases: vec![release("Padre Coraje", 2002, 14)],
            unique_in_anchor_search: Some(true),
            ..CatalogEvidence::default()
        };
        let unique_zero_overlap = Candidate {
            same_name_count_in_provider: 1,
            verified_alias_match: false,
            ..candidate(
                "javier-unique",
                "Javier Ruibal",
                vec![release("Saturno", 2010, 9)],
            )
        };
        assert!(matches!(
            resolve_fixture("Javier Ruibal", &seed, &[unique_zero_overlap]),
            Resolution::Linked { artist, evidence: Proof::U { .. } } if artist.id == "javier-unique"
        ));

        // Generic single-word "Mono" is refused by U even when unique.
        let mono_cand = Candidate {
            same_name_count_in_provider: 1,
            verified_alias_match: false,
            ..candidate("mono-1", "Mono", vec![release("Saturno", 2010, 9)])
        };
        assert!(matches!(
            resolve_fixture("Mono", &seed, &[mono_cand]),
            Resolution::Possible { .. }
        ));

        // Two same-name candidates: never link U.
        let a = candidate(
            "jr-a",
            "Javier Ruibal",
            vec![release("Otro Disco A", 2011, 8)],
        );
        let b = candidate(
            "jr-b",
            "Javier Ruibal",
            vec![release("Otro Disco B", 2012, 8)],
        );
        assert!(matches!(
            resolve_fixture("Javier Ruibal", &seed, &[a, b]),
            Resolution::Possible { artists } if artists.len() == 2
        ));
    }

    #[test]
    fn contradiction_safety_net_auto_unlinks_u_on_year_country_script_or_genre_mismatch() {
        let seed = CatalogEvidence {
            releases: vec![release("Padre Coraje", 2002, 12)],
            country: Some("ES".into()),
            genres: vec!["flamenco".into()],
            unique_in_anchor_search: Some(true),
            ..CatalogEvidence::default()
        };
        let mut wrong_country_year = Candidate {
            same_name_count_in_provider: 1,
            verified_alias_match: false,
            ..candidate(
                "wrong-1",
                "Javier Ruibal",
                vec![release("Tokyo Drift", 2024, 10)],
            )
        };
        if let Some(cat) = wrong_country_year.catalog.as_mut() {
            cat.country = Some("JP".into());
            cat.genres = vec!["ambient".into()];
        }
        assert!(matches!(
            resolve_fixture("Javier Ruibal", &seed, &[wrong_country_year]),
            Resolution::ContradictionAutoUnlinked { reasons, .. } if reasons.iter().any(|r| r.contains("release_years_apart"))
        ));
    }

    #[test]
    fn x_rule_links_musicbrainz_discogs_cross_reference() {
        let seed = CatalogEvidence {
            releases: vec![release("Padre Coraje", 2002, 12)],
            external_urls: vec!["https://www.discogs.com/artist/643508-Javier-Ruibal".into()],
            ..CatalogEvidence::default()
        };
        let cand = Candidate {
            artist: ArtistRef {
                provider: "discogs".into(),
                id: "643508".into(),
            },
            name: "Javier Ruibal".into(),
            is_label: false,
            official_channel: false,
            same_name_count_in_provider: 1,
            verified_alias_match: false,
            catalog: None,
        };
        assert!(matches!(
            resolve_with_settings(
                "Javier Ruibal",
                &[],
                None,
                "discogs",
                true,
                false,
                &seed,
                &[cand],
                &ArtistLinkingSettings::default(),
            ),
            Resolution::Linked { artist, evidence: Proof::X { .. } } if artist.id == "643508"
        ));
    }

    #[test]
    fn a_discogs_relation_requires_the_provider_name_and_yields_to_ambiguity() {
        let seed = CatalogEvidence {
            releases: vec![release("Padre Coraje", 2002, 12)],
            external_urls: vec!["https://www.discogs.com/artist/643508-Javier-Ruibal".into()],
            ..CatalogEvidence::default()
        };
        let mut related = candidate("643508", "Javi Ruibal", Vec::new());
        related.artist.provider = "discogs".into();
        let verify = |rows: &[Candidate]| {
            resolve_with_settings(
                "Javier Ruibal",
                &[],
                None,
                "discogs",
                true,
                false,
                &seed,
                rows,
                &ArtistLinkingSettings::default(),
            )
        };
        assert_eq!(verify(&[related.clone()]), Resolution::NotLinked);

        related.name = "Javier Ruibal".into();
        let mut competing = candidate("145", "Javier Ruibal", seed.releases.clone());
        competing.artist.provider = "discogs".into();
        assert!(
            matches!(verify(&[related, competing]), Resolution::Possible { artists } if artists.len() == 2)
        );
    }

    #[test]
    fn generic_only_overlap_never_links_even_under_relaxed_preset() {
        let seed = CatalogEvidence {
            releases: vec![
                release("Grandes Éxitos", 2010, 14),
                release("Live", 2012, 10),
            ],
            ..CatalogEvidence::default()
        };
        let cand = candidate(
            "namesake",
            "Javier Ruibal",
            vec![
                release("Grandes Éxitos", 2010, 14),
                release("Live", 2012, 10),
            ],
        );
        for preset in [
            ArtistLinkingPreset::Strict,
            ArtistLinkingPreset::Balanced,
            ArtistLinkingPreset::Relaxed,
        ] {
            let res = resolve_with_settings(
                "Javier Ruibal",
                &[],
                None,
                "youtube-music",
                true,
                false,
                &seed,
                &[cand.clone()],
                &ArtistLinkingSettings::for_preset(preset),
            );
            assert!(
                matches!(res, Resolution::Possible { .. }),
                "{preset:?}: {res:?}"
            );
        }
    }

    #[test]
    fn presets_change_decisions_and_relaxed_accepts_short_release_and_six_letter_unique() {
        let seed = CatalogEvidence {
            releases: vec![release("Kala", 2020, 8)],
            ..CatalogEvidence::default()
        };
        let short_release = candidate("c1", "Artist One", vec![release("Kala", 2020, 8)]);
        assert!(matches!(
            resolve_with_settings(
                "Artist One",
                &[],
                None,
                "youtube-music",
                true,
                false,
                &seed,
                &[short_release.clone()],
                &ArtistLinkingSettings::for_preset(ArtistLinkingPreset::Balanced)
            ),
            Resolution::Possible { .. }
        ));
        assert!(matches!(
            resolve_with_settings(
                "Artist One",
                &[],
                None,
                "youtube-music",
                true,
                false,
                &seed,
                &[short_release],
                &ArtistLinkingSettings::for_preset(ArtistLinkingPreset::Relaxed)
            ),
            Resolution::Linked {
                evidence: Proof::R1 { .. },
                ..
            }
        ));

        let tracks = vec![
            RecordingEvidence {
                title: "Lua".into(),
                ..RecordingEvidence::default()
            },
            RecordingEvidence {
                title: "Mar".into(),
                ..RecordingEvidence::default()
            },
        ];
        let track_seed = CatalogEvidence {
            recordings: tracks.clone(),
            ..CatalogEvidence::default()
        };
        let mut short_tracks = candidate("c2", "Artist One", vec![]);
        short_tracks.catalog.as_mut().unwrap().recordings = tracks;
        assert!(matches!(
            resolve_with_settings(
                "Artist One",
                &[],
                None,
                "youtube-music",
                true,
                false,
                &track_seed,
                &[short_tracks],
                &ArtistLinkingSettings::for_preset(ArtistLinkingPreset::Relaxed),
            ),
            Resolution::Possible { .. }
        ));

        let seed = CatalogEvidence {
            unique_in_anchor_search: Some(true),
            ..seed
        };
        let empty_overlap_six = Candidate {
            same_name_count_in_provider: 1,
            verified_alias_match: false,
            ..candidate("c6", "Kavehl", vec![release("Other Album", 2020, 8)])
        };
        let balanced = resolve_with_settings(
            "Kavehl",
            &[],
            None,
            "youtube-music",
            true,
            false,
            &seed,
            &[empty_overlap_six.clone()],
            &ArtistLinkingSettings::for_preset(ArtistLinkingPreset::Balanced),
        );
        let relaxed = resolve_with_settings(
            "Kavehl",
            &[],
            None,
            "youtube-music",
            true,
            false,
            &seed,
            &[empty_overlap_six],
            &ArtistLinkingSettings::for_preset(ArtistLinkingPreset::Relaxed),
        );
        assert!(matches!(balanced, Resolution::Possible { .. }));
        assert!(matches!(
            relaxed,
            Resolution::Linked {
                evidence: Proof::U { .. },
                ..
            }
        ));
    }

    #[test]
    fn names_and_non_latin_rules_remain_intact() {
        assert!(name_matches("The Béla + Gábor", &[], "Bela & Gabor"));
        assert!(name_matches("Сергей", &[], "СЕРГЕЙ"));
        assert!(!name_matches("Сергей", &[], "Sergey"));
        assert!(!eligible_recording("track 99", "Kaval", &[]));
        assert!(eligible_release("live at wembley", "Kaval", &[]));
    }

    fn seed_with_anchor_url(url: &str) -> CatalogEvidence {
        CatalogEvidence {
            external_urls: vec![url.into()],
            ..CatalogEvidence::default()
        }
    }

    #[test]
    fn direct_reference_links_a_differently_named_candidate() {
        // The anchor's own link names a channel whose display name is a romanisation that is
        // not a vetted alias: the reference alone decides, in any script.
        let anchor = ArtistRef {
            provider: "musicbrainz".into(),
            id: "f1fa5a60-33f7-42fb-8c59-de7a0765e6d0".into(),
        };
        let channel = "UCRUKpwxcXCNnJDQdaIHrDBA";
        let seed = seed_with_anchor_url(&format!("https://www.youtube.com/channel/{channel}"));
        let result = resolve_with_settings(
            "조용필",
            &[],
            Some(&anchor),
            "youtube-music",
            true,
            false,
            &seed,
            &[candidate(channel, "Yong Pil Cho", vec![])],
            &ArtistLinkingSettings::default(),
        );
        assert!(matches!(
            result,
            Resolution::Linked { artist, evidence: Proof::X { .. } } if artist.id == channel
        ));
        // A same-script lookalike that nothing references stays out.
        let other = resolve_with_settings(
            "조용필",
            &[],
            Some(&anchor),
            "youtube-music",
            true,
            false,
            &seed,
            &[candidate(
                "UCsomeoneelse000000000000",
                "Yong Pil Cho",
                vec![],
            )],
            &ArtistLinkingSettings::default(),
        );
        assert!(!matches!(other, Resolution::Linked { .. }));
    }

    #[test]
    fn direct_reference_is_not_undone_by_an_unread_same_name_candidate() {
        // Native and Latin seeds must agree: the referenced artist wins even when another
        // candidate's catalog could not be read in time.
        let anchor = ArtistRef {
            provider: "musicbrainz".into(),
            id: "338bbb53-5b96-447a-9444-8906844a0790".into(),
        };
        let seed = seed_with_anchor_url("https://www.discogs.com/artist/726742");
        let mk = |id: &str, name: &str, catalog: bool| {
            let mut row = candidate(id, name, vec![]);
            row.artist.provider = "discogs".into();
            row.verified_alias_match = true;
            if !catalog {
                row.catalog = None;
            }
            row
        };
        for name in ["فيروز", "Fairuz"] {
            let result = resolve_with_settings(
                name,
                &[],
                Some(&anchor),
                "discogs",
                true,
                false,
                &seed,
                &[
                    mk("726742", "Fairuz", true),
                    mk("1639685", "Fairouz", false),
                ],
                &ArtistLinkingSettings::default(),
            );
            assert!(
                matches!(&result, Resolution::Linked { artist, .. } if artist.id == "726742"),
                "{name}: {result:?}"
            );
        }
        // Two referenced candidates remain ambiguous.
        let two = seed_with_anchor_url("https://www.discogs.com/artist/726742");
        let mut two = two;
        two.external_urls
            .push("https://www.discogs.com/artist/1639685".into());
        let result = resolve_with_settings(
            "Fairuz",
            &[],
            Some(&anchor),
            "discogs",
            true,
            false,
            &two,
            &[
                mk("726742", "Fairuz", false),
                mk("1639685", "Fairouz", false),
            ],
            &ArtistLinkingSettings::default(),
        );
        assert!(matches!(result, Resolution::Possible { .. }), "{result:?}");
    }

    #[test]
    fn several_referenced_unread_artists_are_possible_not_an_error() {
        // Lata Mangeshkar: MusicBrainz lists three Discogs pages. None is read; none is saved.
        let anchor = ArtistRef {
            provider: "musicbrainz".into(),
            id: "aeb71bd8-447d-4415-8ea1-2b7d664f67e1".into(),
        };
        let seed = CatalogEvidence {
            external_urls: ["11689613", "342906", "7244812"]
                .iter()
                .map(|id| format!("https://www.discogs.com/artist/{id}"))
                .collect(),
            ..CatalogEvidence::default()
        };
        let rows: Vec<Candidate> = ["11689613", "342906", "7244812"]
            .iter()
            .map(|id| {
                let mut row = candidate(id, "Lata Mangeshkar", Vec::new());
                row.artist.provider = "discogs".into();
                row.catalog = None;
                row
            })
            .collect();
        let result = resolve_with_settings(
            "Lata Mangeshkar",
            &[],
            Some(&anchor),
            "discogs",
            true,
            false,
            &seed,
            &rows,
            &ArtistLinkingSettings::default(),
        );
        assert!(
            matches!(&result, Resolution::Possible { artists } if artists.len() == 3),
            "{result:?}"
        );
    }

    #[test]
    fn numbered_discography_links_by_matching_releases_across_scripts() {
        // Cho Yong-pil: MusicBrainz lists bare titles, Discogs prefixes the album number.
        let seed = CatalogEvidence {
            releases: vec![
                release("Eternally", 1997, 10),
                release("Ambition", 1998, 10),
                release("Over the Rainbow", 2003, 12),
                release("Hello", 2013, 10),
                release("Sailing Sound", 1990, 10),
            ],
            ..CatalogEvidence::default()
        };
        let mut real = candidate(
            "2380377",
            "Cho Yong-Pil",
            vec![
                release("16 Eternally", 1997, 10),
                release("17집 Ambition", 1998, 10),
                release("18집 Over The Rainbow", 2003, 12),
                release("19th Hello", 2013, 10),
                release("12집 Sailing Sound", 1990, 10),
            ],
        );
        real.artist.provider = "discogs".into();
        let mut band = candidate(
            "7735728",
            "조용필과 위대한 탄생",
            vec![release("Some Other Record", 1990, 10)],
        );
        band.artist.provider = "discogs".into();
        let result = resolve_with_settings(
            "조용필",
            &[],
            None,
            "discogs",
            true,
            false,
            &seed,
            &[band.clone(), real.clone()],
            &ArtistLinkingSettings::default(),
        );
        assert!(matches!(
            result,
            Resolution::Linked { artist, evidence: Proof::M { .. } } if artist.id == "2380377"
        ));
        // A namesake with unrelated releases is not linked.
        let mut stranger = candidate(
            "999",
            "Cho Yong-Pil",
            vec![release("Moon River", 2001, 9), release("Gold", 1976, 8)],
        );
        stranger.artist.provider = "discogs".into();
        let result = resolve_with_settings(
            "조용필",
            &[],
            None,
            "discogs",
            true,
            false,
            &seed,
            &[stranger],
            &ArtistLinkingSettings::default(),
        );
        assert!(!matches!(result, Resolution::Linked { .. }), "{result:?}");
    }
}
