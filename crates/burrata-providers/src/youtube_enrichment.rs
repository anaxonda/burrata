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
#[derive(Debug, Clone, Default)]
pub struct Subject {
    pub track_id: String,
    pub title: String,
    pub channel: String,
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

impl Subject {
    pub fn from_track(track: &Track) -> Self {
        let channel = provenance_text(track, &["uploader", "channel", "channelName"])
            .or_else(|| {
                track.provenance[crate::youtube_autoplay_metadata::FIELDS_KEY]["channelName"]
                    .as_str()
                    .map(str::to_owned)
            })
            .unwrap_or_default();
        let fingerprint_recordings = (track.provenance["catalog"]["provider"] == "musicbrainz"
            && track.provenance["catalog"]["verified"] == true)
            .then(|| {
                track.provenance["catalog"]["id"]
                    .as_str()
                    .map(str::to_owned)
            })
            .flatten()
            .into_iter()
            .collect();
        Self {
            track_id: track.id.clone(),
            title: track.title.clone(),
            channel,
            duration_seconds: track.duration_seconds.filter(|d| d.is_finite() && *d > 0.0),
            isrc: track.isrc.as_deref().and_then(normalize_isrc),
            fingerprint_recordings,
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
    pub artwork_url: Option<String>,
    pub isrc: Option<String>,
    pub evidence: Vec<String>,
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
    key: String,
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
    let mut artist_evidence = false;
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
    let isrc = subject
        .isrc
        .as_deref()
        .zip(track.isrc.as_deref().and_then(normalize_isrc))
        .is_some_and(|(have, want)| have == want);
    if isrc {
        score += 0.3;
        evidence.push("isrc".to_owned());
    }
    let fingerprint = candidate.source == "musicbrainz"
        && subject
            .fingerprint_recordings
            .iter()
            .any(|id| *id == track.provider_id);
    if fingerprint {
        score += 0.3;
        evidence.push("fingerprint".to_owned());
    }
    if !(artist_evidence || isrc || fingerprint) || score < MEDIUM_THRESHOLD {
        return None;
    }
    Some(Scored {
        candidate,
        score: score.min(1.0),
        evidence,
        exact_ready: artist_evidence && runtime_known,
        strong_proof: isrc || fingerprint,
        key: format!(
            "{}\n{}",
            artist_search_fold(&track.artist),
            title_search_fold(&track.title)
        ),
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
        // First in source order wins ties.
        .max_by(|(ai, a), (bi, b)| a.score.total_cmp(&b.score).then(bi.cmp(ai)))?
        .1;
    let mut keys: Vec<&str> = scored.iter().map(|s| s.key.as_str()).collect();
    keys.sort_unstable();
    keys.dedup();
    let strong = best.strong_proof || (best.exact_ready && keys.len() == 1);
    let track = &best.candidate.track;
    let mut evidence = best.evidence.clone();
    if strong && !best.strong_proof {
        evidence.push("single-candidate".to_owned());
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
            .filter(|album| !album.is_empty())
            .map(str::to_owned),
        composer: parsed.composer.clone(),
        year: year_of(track).or_else(|| parsed.year.map(|year| year.to_string())),
        artwork_url: track
            .artwork_url
            .clone()
            .filter(|url| url.starts_with("https://")),
        isrc: track.isrc.clone(),
        evidence,
    })
}

/// Parse the row, query the catalogs through `search(source, query)` and
/// evaluate the hits. A failed search is an empty one; the caller decides
/// whether to retry later. Returns `None` when nothing qualifies.
pub async fn find_match<F, Fut>(subject: &Subject, search: F) -> Option<Match>
where
    F: Fn(&'static str, String) -> Fut,
    Fut: Future<Output = Vec<Track>>,
{
    let parsed = youtube_title_parse::parse(&subject.title, &subject.channel);
    let mut candidates = Vec::new();
    for query in queries(&parsed) {
        for source in SOURCES {
            for track in search(source, query.clone()).await.into_iter().take(10) {
                candidates.push(Candidate {
                    source: source.to_owned(),
                    track,
                });
            }
        }
        if let Some(found) = evaluate(subject, &parsed, &candidates) {
            if found.strength == Strength::Strong {
                return Some(found);
            }
        }
    }
    evaluate(subject, &parsed, &candidates)
}

/// Production search over `DiscoveryService`: first page of track results.
pub async fn discovery_search(
    service: &crate::discovery::DiscoveryService,
    source: &'static str,
    query: String,
) -> Vec<Track> {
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
    match service.search_source(request, source).await {
        Ok(page) => page
            .results
            .into_iter()
            .filter(|result| result.kind == "track")
            .filter_map(|result| result.track)
            .collect(),
        Err(_) => Vec::new(),
    }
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
    async fn find_match_stops_after_a_strong_hit_and_tolerates_failed_searches() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = AtomicUsize::new(0);
        let found = find_match(&trifonov(), |source, _query| {
            calls.fetch_add(1, Ordering::SeqCst);
            async move {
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
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(found.strength, Strength::Strong);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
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
