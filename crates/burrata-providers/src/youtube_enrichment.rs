//! Catalog enrichment for YouTube rows that lack artist or album (item 54).
//!
//! `youtube_title_parse` (burrata-core) turns the caption and uploader into
//! search fields; this module queries the catalogs (MusicBrainz, YouTube
//! Music, Spotify) for those fields and scores the candidates. A candidate
//! must match the title (folded) and the runtime within 3 seconds. A match is
//! strong when an ISRC or a fingerprint-verified MusicBrainz recording agrees,
//! or when title, artist evidence and runtime agree and exactly one distinct
//! candidate qualifies. Anything else above the threshold is only a medium
//! match, which the caller turns into a suggestion.
use crate::models::Track;
use burrata_core::recording_identity::{
    artist_search_fold, normalize_isrc, search_fold, title_search_fold,
};
use burrata_core::youtube_title_parse::{self, ParsedYoutubeTitle, TitleForm};
use serde::{Deserialize, Serialize};
use std::future::Future;

/// Catalog sources searched, in preference order.
pub const SOURCES: [&str; 3] = ["musicbrainz", "youtube-music", "spotify"];
/// Largest accepted difference between the row's runtime and the candidate's.
pub const RUNTIME_TOLERANCE_SECONDS: f64 = 3.0;
/// Lowest score that still becomes a suggestion.
pub const MEDIUM_THRESHOLD: f64 = 0.6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Strength {
    Strong,
    Medium,
}

/// What we know about the row being enriched.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Subject {
    pub track_id: String,
    pub title: String,
    pub channel: String,
    pub artist: String,
    pub album: Option<String>,
    pub recording_id: Option<String>,
    pub release_date: Option<String>,
    pub release_ids: Vec<String>,
    pub duration_seconds: Option<f64>,
    pub isrc: Option<String>,
    /// MusicBrainz recording ids already confirmed by a fingerprint lookup.
    pub fingerprint_recordings: Vec<String>,
}

fn provenance_text(track: &Track, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        track.provenance[*key]
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    })
}

fn release_ids(track: &Track) -> Vec<String> {
    let p = &track.provenance;
    [
        &p["releaseId"],
        &p["musicbrainzReleaseId"],
        &p["catalog"]["releaseId"],
        &p["albumId"],
        &p["catalog"]["albumId"],
        &p["recordingContext"]["albumId"],
        &p["albumBrowseId"],
        &p["sourceMetadata"]["albumBrowseId"],
    ]
    .into_iter()
    .filter_map(|v| v.as_str())
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .map(str::to_owned)
    .collect()
}

impl Subject {
    pub fn from_track(track: &Track) -> Self {
        let channel = provenance_text(track, &["uploader", "channel", "channelName"])
            .or_else(|| {
                track.provenance[crate::youtube_autoplay_metadata::FIELDS_KEY]["channelName"]
                    .as_str()
                    .map(str::to_owned)
            })
            .unwrap_or_default();
        let catalog = &track.provenance["catalog"];
        let recording_id = (catalog["provider"] == "musicbrainz" && catalog["verified"] == true)
            .then(|| catalog["recordingId"].as_str())
            .flatten()
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
        Self {
            track_id: track.id.clone(),
            title: track.title.clone(),
            channel,
            duration_seconds: track.duration_seconds.filter(|d| d.is_finite() && *d > 0.0),
            isrc: track.isrc.as_deref().and_then(normalize_isrc),
            artist: track.artist.trim().to_owned(),
            album: track.album.clone().filter(|v| !v.trim().is_empty()),
            recording_id,
            release_date: track.release_date.clone().filter(|v| !v.trim().is_empty()),
            release_ids: release_ids(track),
            fingerprint_recordings: Vec::new(),
        }
    }
}

/// Whether the row is a plain YouTube video worth enriching.
pub fn needs_enrichment(track: &Track) -> bool {
    if track.provider != "youtube"
        || track.playback_range.is_some()
        || track.id != format!("youtube:{}", track.provider_id)
    {
        return false;
    }
    let manual = |name: &str| track.provenance["manualFields"][name] == true;
    let blank = |value: &Option<String>| value.as_ref().is_none_or(|v| v.trim().is_empty());
    (track.artist.trim().is_empty() && !manual("artist"))
        || (blank(&track.album) && !manual("album"))
}

/// Search strings for the parsed caption, most specific first.
pub fn queries(parsed: &ParsedYoutubeTitle) -> Vec<String> {
    let mut out = Vec::new();
    match parsed.form {
        TitleForm::ArtistDashTitle => {
            if let Some(artist) = &parsed.artist {
                out.push(format!("{artist} {}", parsed.title));
            }
        }
        TitleForm::ComposerWork => {
            let mut parts = Vec::new();
            parts.extend(parsed.performer_hint.clone());
            parts.push(parsed.title.clone());
            out.push(parts.join(" "));
            if let Some(composer) = &parsed.composer {
                out.push(format!("{composer} {}", parsed.title));
            }
        }
        TitleForm::Plain => {
            let artist = parsed
                .artist
                .clone()
                .or_else(|| parsed.performer_hint.clone());
            out.push(match artist {
                Some(artist) => format!("{artist} {}", parsed.title),
                None => parsed.title.clone(),
            });
        }
    }
    out.retain(|query| !query.trim().is_empty());
    out.dedup();
    out
}

/// One catalog hit.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub source: String,
    pub track: Track,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Match {
    pub strength: Strength,
    pub score: f64,
    pub source: String,
    pub provider_id: String,
    pub url: String,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub composer: Option<String>,
    pub year: Option<String>,
    #[serde(default)]
    pub edition_date: Option<String>,
    #[serde(default)]
    pub edition_ids: Vec<String>,
    pub artwork_url: Option<String>,
    pub isrc: Option<String>,
    pub evidence: Vec<String>,
}

impl Subject {
    pub(crate) fn accepts_edition(&self, date: Option<&str>, ids: &[String]) -> bool {
        // Compare all saved evidence. A less precise date cannot verify a
        // more precise saved date, nor can a caption verify an edition.
        self.release_date.as_deref().is_none_or(|saved| {
            let saved = saved.trim();
            date.is_some_and(|candidate| {
                let candidate = candidate.trim();
                matches!(saved.len(), 4 | 7 | 10)
                    && (candidate == saved
                        || candidate
                            .strip_prefix(saved)
                            .is_some_and(|rest| rest.starts_with('-')))
            })
        }) && self
            .release_ids
            .iter()
            .all(|saved| !ids.is_empty() && ids.iter().all(|id| id == saved))
    }
}

/// Split a catalog credit ("A, B & C") into folded names.
fn credit_names(credit: &str) -> Vec<String> {
    credit
        .replace(" & ", ",")
        .replace(" and ", ",")
        .replace(" feat. ", ",")
        .replace(" feat ", ",")
        .replace(" ft. ", ",")
        .split(',')
        .map(artist_search_fold)
        .filter(|name| !name.is_empty())
        .collect()
}

fn name_in_credit(name: &str, credit: &str) -> bool {
    let wanted = artist_search_fold(name);
    !wanted.is_empty()
        && (artist_search_fold(credit) == wanted
            || credit_names(credit).iter().any(|have| *have == wanted))
}

fn title_matches(parsed: &ParsedYoutubeTitle, subject_title: &str, candidate: &str) -> bool {
    let have = title_search_fold(candidate);
    if have.is_empty() {
        return false;
    }
    let (clean, _) = youtube_title_parse::strip_presentation_noise(subject_title);
    let wanted = title_search_fold(&parsed.title);
    if have == wanted || have == title_search_fold(&clean) {
        return true;
    }
    // Catalogs often prefix the composer: "Composer: Work".
    parsed.form == TitleForm::ComposerWork
        && !wanted.is_empty()
        && have.ends_with(&format!(" {wanted}"))
        && parsed
            .composer
            .as_deref()
            .is_some_and(|composer| have.starts_with(&search_fold(composer).replace('"', "")))
}

struct Scored<'a> {
    candidate: &'a Candidate,
    score: f64,
    evidence: Vec<String>,
    exact_ready: bool,
    strong_proof: bool,
}

fn year_of(track: &Track) -> Option<String> {
    let date = track.release_date.as_deref()?.trim();
    let year = date.get(..4)?;
    (year.bytes().all(|b| b.is_ascii_digit())).then(|| year.to_owned())
}

fn score<'a>(
    subject: &Subject,
    parsed: &ParsedYoutubeTitle,
    candidate: &'a Candidate,
) -> Option<Scored<'a>> {
    let track = &candidate.track;
    if track.provider_id.is_empty() || track.artist.trim().is_empty() {
        return None;
    }
    if !title_matches(parsed, &subject.title, &track.title) {
        return None;
    }
    let mut score = 0.4;
    let mut evidence = vec!["title".to_owned()];
    let mut runtime_known = false;
    match (subject.duration_seconds, track.duration_seconds) {
        (Some(want), Some(have)) if have.is_finite() && have > 0.0 => {
            let delta = (want - have).abs();
            if delta > RUNTIME_TOLERANCE_SECONDS {
                return None;
            }
            runtime_known = true;
            score += if delta <= 1.0 { 0.25 } else { 0.15 };
            evidence.push("runtime".to_owned());
        }
        // The row has no runtime to compare: allow it, but never strongly.
        (None, _) => {}
        _ => return None,
    }
    // A caption that names an artist must agree with the candidate.
    let mut artist_evidence = !subject.artist.is_empty();
    if artist_evidence {
        if !name_in_credit(&subject.artist, &track.artist) {
            return None;
        }
        evidence.push("saved-artist".to_owned());
        score += 0.25;
    }
    if let Some(album) = &subject.album {
        if track
            .album
            .as_deref()
            .is_none_or(|v| search_fold(v) != search_fold(album))
        {
            return None;
        }
    }
    if let Some(artist) = &parsed.artist {
        if !name_in_credit(artist, &track.artist) {
            return None;
        }
        score += 0.3;
        artist_evidence = true;
        evidence.push("artist".to_owned());
    } else if let Some(hint) = &parsed.performer_hint {
        let matches_hint = name_in_credit(hint, &track.artist);
        if matches_hint {
            score += 0.25;
            artist_evidence = true;
            evidence.push("performer".to_owned());
        } else if parsed.form == TitleForm::ComposerWork {
            // Another performer's recording of the same work.
            return None;
        }
    }
    if let Some(composer) = &parsed.composer {
        let composer_fold = search_fold(composer).replace('"', "");
        let surname = composer_fold.split_whitespace().last().unwrap_or_default();
        if !surname.is_empty()
            && search_fold(&format!("{} {}", track.artist, track.title)).contains(surname)
        {
            score += 0.05;
            evidence.push("composer".to_owned());
        }
    }
    let isrc = match (
        subject.isrc.as_ref(),
        track.isrc.as_deref().and_then(normalize_isrc),
    ) {
        (Some(want), Some(have)) if want != &have => return None,
        (Some(_), Some(_)) => true,
        _ => false,
    };
    let recording = candidate.source == "musicbrainz" && subject.recording_id.is_some();
    if recording {
        if subject.recording_id.as_ref() != Some(&track.provider_id) {
            return None;
        }
        evidence.push("recording-id".to_owned());
        score += 0.3;
    }
    if isrc {
        score += 0.3;
        evidence.push("isrc".to_owned());
    }
    let fingerprint = candidate.source == "musicbrainz"
        && subject
            .fingerprint_recordings
            .iter()
            .any(|id| *id == track.provider_id);
    if candidate.source == "musicbrainz"
        && !subject.fingerprint_recordings.is_empty()
        && !fingerprint
    {
        return None;
    }
    if fingerprint {
        score += 0.3;
        evidence.push("fingerprint".to_owned());
    }
    if !(artist_evidence || isrc || fingerprint || recording) || score < MEDIUM_THRESHOLD {
        return None;
    }
    Some(Scored {
        candidate,
        score: score.min(1.0),
        evidence,
        exact_ready: artist_evidence && runtime_known,
        strong_proof: isrc || fingerprint || recording,
    })
}

/// Pick the best match from `candidates`, if any is good enough.
pub fn evaluate(
    subject: &Subject,
    parsed: &ParsedYoutubeTitle,
    candidates: &[Candidate],
) -> Option<Match> {
    let scored: Vec<Scored> = candidates
        .iter()
        .filter_map(|candidate| score(subject, parsed, candidate))
        .collect();
    let best = scored
        .iter()
        .enumerate()
        // A capped score must never outrank an identifier match.
        .max_by(|(ai, a), (bi, b)| {
            a.strong_proof
                .cmp(&b.strong_proof)
                .then(a.score.total_cmp(&b.score))
                .then(bi.cmp(ai))
        })?
        .1;
    let track = &best.candidate.track;
    // Repeated searches may return exactly the same listing. A recording
    // identifier alone does not prove which release supplied its cover.
    let same_listing = |s: &Scored<'_>| {
        let other = &s.candidate.track;
        s.candidate.source == best.candidate.source
            && other.provider_id == track.provider_id
            && release_ids(other) == release_ids(track)
            && other.album == track.album
            && other.release_date == track.release_date
            && other.artwork_url == track.artwork_url
            && other.isrc == track.isrc
            && artist_search_fold(&other.artist) == artist_search_fold(&track.artist)
    };
    let unique = scored.iter().all(&same_listing);
    let unique_proof =
        best.strong_proof && scored.iter().filter(|s| s.strong_proof).all(&same_listing);
    let strong = unique_proof || (unique && best.exact_ready);
    // Identifier proof can select the recording while leaving its edition
    // unknown. Only the artist and caption composer are safe in that case.
    let edition_ids = release_ids(track);
    let ambiguous = scored.iter().any(|s| {
        s.candidate.source == "musicbrainz"
            && s.candidate.track.provenance["catalog"]["ambiguousRelease"] != false
    });
    let conflict = !subject.accepts_edition(track.release_date.as_deref(), &edition_ids);
    let withhold_release = (strong && !unique) || ambiguous || conflict;
    let mut evidence = best.evidence.clone();
    if strong && !best.strong_proof {
        evidence.push("single-candidate".to_owned());
    }
    if conflict {
        evidence.push("release-conflict".into());
    }
    if !unique || ambiguous {
        evidence.push("ambiguous-release".to_owned());
    }
    let caption_year = (best.candidate.source != "musicbrainz")
        .then_some(parsed.year)
        .flatten();
    if !withhold_release && year_of(track).is_none() && caption_year.is_some() {
        evidence.push("caption-year".to_owned());
    }
    Some(Match {
        strength: if strong {
            Strength::Strong
        } else {
            Strength::Medium
        },
        score: best.score,
        source: best.candidate.source.clone(),
        provider_id: track.provider_id.clone(),
        url: track.source_url.clone(),
        title: track.title.clone(),
        artist: track.artist.trim().to_owned(),
        album: track
            .album
            .as_deref()
            .map(str::trim)
            .filter(|album| !withhold_release && !album.is_empty())
            .map(str::to_owned),
        composer: parsed.composer.clone(),
        edition_date: track.release_date.clone().filter(|_| !withhold_release),
        edition_ids: if withhold_release {
            vec![]
        } else {
            edition_ids
        },
        year: year_of(track)
            .or_else(|| caption_year.map(|year| year.to_string()))
            .filter(|_| !withhold_release),
        artwork_url: track
            .artwork_url
            .clone()
            .filter(|url| !withhold_release && url.starts_with("https://")),
        isrc: track.isrc.clone(),
        evidence,
    })
}

/// Parse the row, query the catalogs through `search(source, query)` and
/// evaluate all caption variants before deciding uniqueness. A partial
/// page can supply a suggestion, never permission for an automatic edit.
pub async fn find_match<F, Fut>(subject: &Subject, search: F) -> Result<Option<Match>, String>
where
    F: Fn(&'static str, String) -> Fut,
    Fut: Future<Output = Option<(Vec<Track>, bool)>>,
{
    find_match_in(subject, &SOURCES, search).await
}

/// `find_match` over a chosen subset of the catalogs.
pub async fn find_match_in<F, Fut>(
    subject: &Subject,
    sources: &[&'static str],
    search: F,
) -> Result<Option<Match>, String>
where
    F: Fn(&'static str, String) -> Fut,
    Fut: Future<Output = Option<(Vec<Track>, bool)>>,
{
    let parsed = youtube_title_parse::parse(&subject.title, &subject.channel);
    let mut candidates = Vec::new();
    let mut complete = true;
    let mut failed = false;
    for query in queries(&parsed) {
        for source in sources.iter().copied() {
            let Some((tracks, whole)) = search(source, query.clone()).await else {
                failed = true;
                continue;
            };
            complete &= whole && tracks.len() <= 10;
            for track in tracks.into_iter().take(10) {
                candidates.push(Candidate {
                    source: source.to_owned(),
                    track,
                });
            }
        }
    }
    let mut found = evaluate(subject, &parsed, &candidates);
    if let Some(hit) = &mut found {
        if failed || !complete {
            hit.strength = Strength::Medium;
            hit.evidence.retain(|e| e != "single-candidate");
            hit.evidence.push("partial-search".into());
        }
    } else if failed {
        return Err("Catalog search temporarily unavailable".into());
    }
    Ok(found)
}

/// Production search over `DiscoveryService`: first page of track results.
pub async fn discovery_search(
    service: &crate::discovery::DiscoveryService,
    source: &'static str,
    query: String,
) -> Option<(Vec<Track>, bool)> {
    if let Some(page) = discovery_search_once(service, source, query.clone()).await {
        return Some(page);
    }
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    discovery_search_once(service, source, query).await
}

/// One upstream attempt for callers that manage their own retry budget.
pub(crate) async fn discovery_search_once(
    service: &crate::discovery::DiscoveryService,
    source: &'static str,
    query: String,
) -> Option<(Vec<Track>, bool)> {
    let request = crate::discovery::DiscoveryRequest {
        query,
        source_ids: vec![source.to_owned()],
        kinds: vec!["track".to_owned()],
        cursor: None,
        limit: Some(10),
        isrc: None,
        exact_video_url: false,
        uploaded: None,
    };
    let page = service.search_source(request, source).await.ok()?;
    let whole = page.complete && page.next_cursor.is_none() && page.warnings.is_empty();
    Some((
        page.results
            .into_iter()
            .filter(|result| result.kind == "track")
            .filter_map(|result| result.track)
            .collect(),
        whole,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cat(source: &str, id: &str, artist: &str, title: &str, secs: f64, album: &str) -> Candidate {
        Candidate {
            source: source.into(),
            track: Track {
                id: format!("{source}:{id}"),
                provider: source.into(),
                provider_id: id.into(),
                source_url: format!("https://example.com/{id}"),
                artist: artist.into(),
                title: title.into(),
                album: Some(album.into()),
                duration_seconds: Some(secs),
                release_date: Some("2026-03-01".into()),
                provenance: serde_json::json!({"catalog":{"ambiguousRelease":false}}),
                artwork_url: Some("https://img.example.com/a.jpg".into()),
                ..Track::default()
            },
        }
    }

    fn trifonov() -> Subject {
        Subject {
            track_id: "youtube:EaSdMWyQwF8".into(),
            title: "\"Bullumba\" Landestoy: El vals de Santo Domingo".into(),
            channel: "Daniil Trifonov".into(),
            duration_seconds: Some(215.0),
            ..Subject::default()
        }
    }

    fn eval(subject: &Subject, candidates: &[Candidate]) -> Option<Match> {
        let parsed = youtube_title_parse::parse(&subject.title, &subject.channel);
        evaluate(subject, &parsed, candidates)
    }

    #[test]
    fn metadata_regression_same_credit_different_releases_require_review() {
        let mut subject = trifonov();
        let mut first = cat(
            "musicbrainz",
            "m1",
            "Daniil Trifonov",
            "El vals de Santo Domingo",
            215.0,
            "First",
        );
        let mut second = cat(
            "musicbrainz",
            "m2",
            "Daniil Trifonov",
            "El vals de Santo Domingo",
            215.0,
            "Second",
        );
        second.track.release_date = Some("2020".into());
        second.track.artwork_url = Some("https://img.example.com/b.jpg".into());
        assert_eq!(
            eval(&subject, &[first.clone(), second.clone()])
                .unwrap()
                .strength,
            Strength::Medium
        );
        subject.isrc = Some("USABC1234567".into());
        first.track.isrc = subject.isrc.clone();
        second.track.isrc = subject.isrc.clone();
        assert_eq!(
            eval(&subject, &[first.clone(), second.clone()])
                .unwrap()
                .strength,
            Strength::Medium
        );
        second.track.isrc = Some("USABC1234568".into());
        assert!(eval(&subject, &[second]).is_none());
        let saved = Subject::from_track(&Track {
            title: subject.title,
            artist: "Different Pianist".into(),
            duration_seconds: Some(215.0),
            provenance: serde_json::json!({"channelName":"Daniil Trifonov","manualFields":{"artist":true}}),
            ..Default::default()
        });
        assert!(eval(&saved, &[first]).is_none());
    }

    #[test]
    fn single_exact_performer_work_runtime_is_strong() {
        let found = eval(
            &trifonov(),
            &[
                cat(
                    "youtube-music",
                    "x1",
                    "Daniil Trifonov, Rafael Bullumba Landestoy",
                    "El vals de Santo Domingo",
                    216.2,
                    "Bullumba Landestoy: Works",
                ),
                cat(
                    "musicbrainz",
                    "m9",
                    "Someone Else",
                    "El vals de Santo Domingo",
                    215.0,
                    "Other",
                ),
            ],
        )
        .expect("match");
        assert_eq!(found.strength, Strength::Strong);
        assert_eq!(found.source, "youtube-music");
        assert_eq!(found.composer.as_deref(), Some("\"Bullumba\" Landestoy"));
        assert_eq!(found.year.as_deref(), Some("2026"));
        assert!(found.evidence.contains(&"single-candidate".to_owned()));
    }

    #[test]
    fn runtime_outside_three_seconds_is_rejected() {
        assert!(eval(
            &trifonov(),
            &[cat(
                "youtube-music",
                "x1",
                "Daniil Trifonov",
                "El vals de Santo Domingo",
                219.5,
                "A"
            )],
        )
        .is_none());
    }

    #[test]
    fn two_distinct_artists_make_the_match_medium() {
        let subject = Subject {
            title: "Artist A - Tune (Official Audio)".into(),
            channel: "Artist A".into(),
            duration_seconds: Some(200.0),
            ..Subject::default()
        };
        let found = eval(
            &subject,
            &[
                cat("musicbrainz", "m1", "Artist A", "Tune", 200.0, "First"),
                cat(
                    "youtube-music",
                    "y1",
                    "Artist A feat. B",
                    "Tune",
                    201.0,
                    "Second",
                ),
            ],
        )
        .expect("match");
        // Both credit Artist A but are distinct identities: ambiguous.
        assert_eq!(found.strength, Strength::Medium);
    }

    #[test]
    fn caption_artist_must_agree_with_candidate() {
        let subject = Subject {
            title: "Goran Bregovic - Ederlezi".into(),
            channel: "Uploader".into(),
            duration_seconds: Some(200.0),
            ..Subject::default()
        };
        assert!(eval(
            &subject,
            &[cat(
                "musicbrainz",
                "m1",
                "Other Band",
                "Ederlezi",
                200.0,
                "A"
            )]
        )
        .is_none());
        let found = eval(
            &subject,
            &[cat(
                "musicbrainz",
                "m1",
                "Goran Bregović",
                "Ederlezi",
                199.0,
                "Tales and Songs",
            )],
        )
        .unwrap();
        assert_eq!(found.strength, Strength::Strong);
        assert_eq!(found.album.as_deref(), Some("Tales and Songs"));
    }

    #[test]
    fn isrc_and_fingerprint_are_strong_even_with_many_candidates() {
        let mut subject = Subject {
            title: "Artist A - Tune".into(),
            channel: "Artist A".into(),
            duration_seconds: Some(200.0),
            isrc: Some("USABC1234567".into()),
            ..Subject::default()
        };
        let mut with_isrc = cat("spotify", "s1", "Artist A", "Tune", 200.0, "Hit");
        with_isrc.track.isrc = Some("US-ABC-12-34567".into());
        let other = cat(
            "musicbrainz",
            "m1",
            "Artist A, Guest",
            "Tune",
            200.0,
            "Other",
        );
        let found = eval(&subject, &[other.clone(), with_isrc]).unwrap();
        assert_eq!(
            (found.strength, found.source.as_str()),
            (Strength::Strong, "spotify")
        );
        assert!(found.album.is_none() && found.year.is_none() && found.artwork_url.is_none());
        subject.isrc = None;
        subject.fingerprint_recordings = vec!["m1".into()];
        let found = eval(
            &subject,
            &[
                other,
                cat("spotify", "s1", "Artist A", "Tune", 200.0, "Hit"),
            ],
        )
        .unwrap();
        assert_eq!(
            (found.strength, found.source.as_str()),
            (Strength::Strong, "musicbrainz")
        );
    }

    #[test]
    fn missing_row_runtime_never_strong_and_generic_titles_need_artist_evidence() {
        let subject = Subject {
            title: "Artist A - Tune".into(),
            channel: "Artist A".into(),
            duration_seconds: None,
            ..Subject::default()
        };
        let found = eval(
            &subject,
            &[cat("musicbrainz", "m1", "Artist A", "Tune", 200.0, "X")],
        )
        .unwrap();
        assert_eq!(found.strength, Strength::Medium);
        let plain = Subject {
            title: "Intro".into(),
            channel: "Lyrics HQ".into(),
            duration_seconds: Some(60.0),
            ..Subject::default()
        };
        assert!(eval(
            &plain,
            &[cat("musicbrainz", "m1", "Real Band", "Intro", 60.0, "X")]
        )
        .is_none());
    }

    #[test]
    fn composer_prefixed_catalog_titles_match_the_work() {
        let found = eval(
            &trifonov(),
            &[cat(
                "youtube-music",
                "x1",
                "Daniil Trifonov",
                "Bullumba Landestoy: El vals de Santo Domingo",
                215.0,
                "A",
            )],
        );
        assert!(found.is_some());
    }

    #[test]
    fn queries_follow_the_caption_shape() {
        let parsed = youtube_title_parse::parse(
            "\"Bullumba\" Landestoy: El vals de Santo Domingo",
            "Daniil Trifonov",
        );
        let q = queries(&parsed);
        assert_eq!(q[0], "Daniil Trifonov El vals de Santo Domingo");
        assert_eq!(q.len(), 2);
    }

    #[tokio::test]
    async fn find_match_checks_both_queries_and_deduplicates_repeat_listings() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = AtomicUsize::new(0);
        let found = find_match(&trifonov(), |source, _query| {
            calls.fetch_add(1, Ordering::SeqCst);
            async move {
                Some((
                    match source {
                        "musicbrainz" => Vec::new(),
                        "youtube-music" => vec![
                            cat(
                                "youtube-music",
                                "x1",
                                "Daniil Trifonov",
                                "El vals de Santo Domingo",
                                215.0,
                                "A",
                            )
                            .track,
                        ],
                        _ => Vec::new(),
                    },
                    true,
                ))
            }
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(found.strength, Strength::Strong);
        assert_eq!(calls.load(Ordering::SeqCst), 6);

        let partial = find_match(&trifonov(), |source, _| async move {
            (source == "musicbrainz").then(|| {
                (
                    vec![
                        cat(
                            source,
                            "a",
                            "Daniil Trifonov",
                            "El vals de Santo Domingo",
                            215.0,
                            "A",
                        )
                        .track,
                    ],
                    true,
                )
            })
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(partial.strength, Strength::Medium);
        assert!(find_match(&trifonov(), |_, _| async { None })
            .await
            .is_err());
    }

    #[test]
    fn needs_enrichment_respects_manual_fields() {
        let mut track = Track {
            id: "youtube:abc".into(),
            provider: "youtube".into(),
            provider_id: "abc".into(),
            title: "T".into(),
            ..Track::default()
        };
        assert!(needs_enrichment(&track));
        track.artist = "A".into();
        track.album = Some("B".into());
        assert!(!needs_enrichment(&track));
        track.album = None;
        track.provenance = serde_json::json!({"manualFields": {"album": true}});
        assert!(!needs_enrichment(&track));
    }
}
