//! Download source choice: which providers to search, how candidates are
//! ranked, and which one an automatic pick takes.
//!
//! This is the logic the desktop UI's batch loop (`resolveBatchSource`)
//! used to hold. It lives here so every surface (the daemon, the app, MCP,
//! the CLI) picks the same source from the same preferences. The I/O
//! (searching providers, inspecting a candidate, assessing a match) is behind
//! [`SourceOps`], so the policy is unit-testable without a network.
use crate::BoxFuture;
use burrata_core::models::{Candidate, CandidateSource, Settings, Track};
use burrata_core::recording_match::{
    Comparison, MatchAction, MatchAssessment, MatchRelationship, ProofStrength,
};
use burrata_providers::source_fallback::DOWNLOAD_SOURCE_PROVIDERS;

/// How many ranked candidates of one provider are inspected before moving on
/// to the next provider.
pub const INSPECT_WINDOW: usize = 3;

/// The providers an automatic pick searches, in order: the preferred source
/// first (or `primary_override`), then the configured fallbacks when
/// fallback is enabled. Unknown and duplicate ids are dropped, and Bandcamp
/// only when it is available.
pub fn provider_order(
    settings: &Settings,
    primary_override: Option<&str>,
    bandcamp_available: bool,
) -> Vec<String> {
    let preferred = settings.preferred_download_source.as_str();
    let primary = primary_override.unwrap_or(
        if DOWNLOAD_SOURCE_PROVIDERS.contains(&preferred)
            && (preferred != "bandcamp" || bandcamp_available)
        {
            preferred
        } else {
            "youtube"
        },
    );
    let mut order: Vec<String> = Vec::new();
    let fallbacks = settings
        .download_fallback_enabled
        .then_some(settings.download_fallback_sources.as_slice())
        .unwrap_or_default();
    for id in std::iter::once(primary).chain(fallbacks.iter().map(String::as_str)) {
        if DOWNLOAD_SOURCE_PROVIDERS.contains(&id)
            && (id != "bandcamp" || bandcamp_available)
            && !order.iter().any(|seen| seen == id)
        {
            order.push(id.to_owned());
        }
    }
    order
}

/// A Soulseek candidate with a complete peer locator.
pub fn is_usable_soulseek(candidate: &Candidate) -> bool {
    candidate.provider == "slskd"
        && candidate.permission != "restricted"
        && matches!(
            &candidate.source,
            Some(CandidateSource::Soulseek { username, filename, .. })
                if !username.trim().is_empty() && !filename.trim().is_empty()
        )
}

/// Candidates of `provider` that may be downloaded, best legacy score first.
pub fn eligible_candidates(provider: &str, candidates: Vec<Candidate>) -> Vec<Candidate> {
    let mut kept: Vec<Candidate> = candidates
        .into_iter()
        .filter(|candidate| {
            if provider == "slskd" {
                is_usable_soulseek(candidate)
            } else {
                candidate.provider == provider && candidate.permission != "restricted"
            }
        })
        .collect();
    kept.sort_by(|a, b| b.score.total_cmp(&a.score));
    kept
}

/// An accepted recording match: policy says accept and the identity is not
/// merely unresolved.
pub fn accepted(assessment: &MatchAssessment) -> bool {
    assessment.action == MatchAction::Accept
        && assessment.relationship != MatchRelationship::Unresolved
}

/// Sort key, best first: relationship, action, proof strength, fewer unknown
/// dimensions, assessable, then the provider's own score.
#[derive(Debug, Clone, Copy, PartialEq)]
struct RankKey {
    relationship: u8,
    action: u8,
    proof: u8,
    unknowns: u8,
    errored: bool,
    score: f64,
}

fn rank_key(assessment: Option<&MatchAssessment>, score: f64) -> RankKey {
    let Some(a) = assessment else {
        return RankKey {
            relationship: 0,
            action: 0,
            proof: 0,
            unknowns: 7,
            errored: true,
            score,
        };
    };
    let d = &a.dimensions;
    RankKey {
        relationship: match a.relationship {
            MatchRelationship::Exact => 3,
            MatchRelationship::Probable => 2,
            MatchRelationship::Alternative => 1,
            MatchRelationship::Unresolved => 0,
        },
        action: match a.action {
            MatchAction::Accept => 3,
            MatchAction::Inspect => 2,
            MatchAction::Enrich => 1,
            MatchAction::Reject => 0,
        },
        proof: match a.proof_strength {
            ProofStrength::AudioFingerprint => 2,
            ProofStrength::RecordingIdentifier => 1,
            ProofStrength::MetadataOnly => 0,
        },
        unknowns: [
            d.title, d.artists, d.guests, d.version, d.runtime, d.isrc, d.work,
        ]
        .iter()
        .filter(|value| **value == Comparison::Unknown)
        .count() as u8,
        errored: false,
        score,
    }
}

/// Order candidates best first. Assessments are paired by position; `None`
/// means the pre-assessment was unavailable, which never removes a candidate.
pub fn rank_candidates(items: Vec<(Candidate, Option<MatchAssessment>)>) -> Vec<Candidate> {
    let mut keyed: Vec<(usize, RankKey, Candidate)> = items
        .into_iter()
        .enumerate()
        .map(|(index, (candidate, assessment))| {
            (
                index,
                rank_key(assessment.as_ref(), candidate.score),
                candidate,
            )
        })
        .collect();
    keyed.sort_by(|(ai, a, _), (bi, b, _)| {
        b.relationship
            .cmp(&a.relationship)
            .then(b.action.cmp(&a.action))
            .then(b.proof.cmp(&a.proof))
            .then(a.unknowns.cmp(&b.unknowns))
            .then(a.errored.cmp(&b.errored))
            .then(b.score.total_cmp(&a.score))
            .then(ai.cmp(bi))
    });
    keyed.into_iter().map(|(_, _, c)| c).collect()
}

/// The I/O a source pick needs.
pub trait SourceOps: Send + Sync {
    /// Search one provider for `track`.
    fn find<'a>(
        &'a self,
        track: &'a Track,
        provider: &'a str,
    ) -> BoxFuture<'a, Result<Vec<Candidate>, String>>;
    fn soulseek_help<'a>(
        &'a self,
        _track: &'a Track,
        _rows: Vec<Candidate>,
    ) -> BoxFuture<'a, Option<Candidate>> {
        Box::pin(async { None })
    }
    /// Fill in formats/chapters of a non-Soulseek candidate.
    fn inspect<'a>(
        &'a self,
        track: &'a Track,
        candidate: &'a Candidate,
    ) -> BoxFuture<'a, Result<Candidate, String>>;
    /// Recording-match policy for a candidate.
    fn assess(&self, track: &Track, candidate: &Candidate) -> Result<MatchAssessment, String>;
    fn cancelled(&self) -> bool;
}

/// What an automatic pick found for one track.
#[derive(Debug, Default)]
pub struct Resolution {
    pub candidate: Option<Candidate>,
    pub failures: Vec<String>,
    /// No acceptable Soulseek source now, and the user chose to wait for one.
    pub waiting_for_soulseek: bool,
}

/// Pick the best acceptable source for `track`.
///
/// `linked` is a source the track already points at (tried first when its
/// provider is searched). `soulseek_album` replaces the Soulseek search with
/// the candidate assigned by an album-folder match.
pub async fn resolve_source(
    ops: &dyn SourceOps,
    track: &Track,
    providers: &[String],
    linked: Option<Candidate>,
    soulseek_album: Option<Candidate>,
    wait_for_soulseek: bool,
) -> Resolution {
    let mut failures: Vec<String> = Vec::new();

    async fn verify(
        ops: &dyn SourceOps,
        track: &Track,
        candidate: &Candidate,
        failures: &mut Vec<String>,
    ) -> Option<Candidate> {
        if ops.cancelled() || candidate.permission == "restricted" {
            return None;
        }
        let result = if candidate.provider == "slskd" {
            if !is_usable_soulseek(candidate) {
                return None;
            }
            candidate.clone()
        } else {
            match ops.inspect(track, candidate).await {
                Ok(result) => result,
                Err(error) => {
                    failures.push(format!("{}: {error}", candidate.provider));
                    return None;
                }
            }
        };
        if result.provider != candidate.provider
            || result.id != candidate.id
            || result.url != candidate.url
        {
            failures.push(format!(
                "{}: inspection changed the selected source identity",
                candidate.provider
            ));
            return None;
        }
        if ops.cancelled() || result.permission == "restricted" {
            return None;
        }
        match ops.assess(track, &result) {
            Ok(assessment) if accepted(&assessment) => Some(result),
            Ok(assessment) => {
                failures.push(format!(
                    "{}: {} was not accepted by recording match policy: {}",
                    candidate.provider,
                    if candidate.title.is_empty() {
                        "candidate"
                    } else {
                        &candidate.title
                    },
                    rejection_reason(&assessment)
                ));
                None
            }
            Err(error) => {
                failures.push(format!("{}: {error}", candidate.provider));
                None
            }
        }
    }

    if let Some(linked) = linked.filter(|c| providers.iter().any(|p| *p == c.provider)) {
        if let Some(found) = verify(ops, track, &linked, &mut failures).await {
            return Resolution {
                candidate: Some(found),
                failures,
                waiting_for_soulseek: false,
            };
        }
    }

    let mut unresolved = None;
    let mut waiting_for_soulseek = false;
    for provider in providers {
        if ops.cancelled() {
            break;
        }
        let found = match (provider.as_str(), &soulseek_album) {
            ("slskd", Some(assigned)) => Ok(vec![assigned.clone()]),
            _ => ops.find(track, provider).await,
        };
        let candidates = match found {
            Ok(candidates) => candidates,
            Err(error) => {
                failures.push(format!("{provider}: {error}"));
                if provider == "slskd" && wait_for_soulseek && !ops.cancelled() {
                    return Resolution {
                        candidate: None,
                        failures,
                        waiting_for_soulseek: true,
                    };
                }
                continue;
            }
        };
        if ops.cancelled() {
            break;
        }
        let selected = eligible_candidates(provider, candidates);
        let ranked = rank_candidates(
            selected
                .into_iter()
                .map(|candidate| {
                    let assessment = ops.assess(track, &candidate).ok();
                    (candidate, assessment)
                })
                .collect(),
        );
        let window = &ranked[..ranked.len().min(INSPECT_WINDOW)];
        if window.is_empty() {
            failures.push(format!("{provider}: no suitable source found"));
        }
        for candidate in window {
            let before = failures.len();
            if let Some(found) = verify(ops, track, candidate, &mut failures).await {
                return Resolution {
                    candidate: Some(found),
                    failures,
                    waiting_for_soulseek: false,
                };
            }
            if !ops.cancelled() && failures.len() == before {
                failures.push(format!(
                    "{provider}: {} was not accepted by recording match policy",
                    if candidate.title.is_empty() {
                        "candidate"
                    } else {
                        &candidate.title
                    }
                ));
            }
        }
        if provider == "slskd" {
            if soulseek_album.is_none() {
                unresolved = Some(ranked);
            }
            if wait_for_soulseek {
                waiting_for_soulseek = true;
                break;
            }
        }
    }
    let candidate = match unresolved {
        Some(rows) if !ops.cancelled() => ops
            .soulseek_help(track, rows)
            .await
            .filter(|c| !ops.cancelled() && is_usable_soulseek(c)),
        _ => None,
    };
    Resolution {
        waiting_for_soulseek: waiting_for_soulseek && candidate.is_none() && !ops.cancelled(),
        candidate,
        failures,
    }
}

fn rejection_reason(assessment: &MatchAssessment) -> String {
    let d = &assessment.dimensions;
    let named = [
        ("title", d.title),
        ("performer credits", d.artists),
        ("guest credits", d.guests),
        ("version", d.version),
        ("duration", d.runtime),
        ("recording identifier", d.isrc),
        ("work", d.work),
    ];
    let conflicts: Vec<&str> = named
        .iter()
        .filter(|(_, value)| *value == Comparison::Conflict)
        .map(|(name, _)| *name)
        .collect();
    if conflicts.is_empty() {
        "insufficient recording evidence".into()
    } else {
        format!("conflicting {}", conflicts.join(", "))
    }
}

/// Whether every track names the same, non-empty album (so one Soulseek
/// folder can serve the whole set).
pub fn same_album(tracks: &[Track]) -> bool {
    fn key(value: &Option<String>) -> String {
        value
            .as_deref()
            .unwrap_or("")
            .to_lowercase()
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { ' ' })
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }
    tracks.len() > 1 && {
        let first = key(&tracks[0].album);
        !first.is_empty() && tracks.iter().all(|t| key(&t.album) == first)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use burrata_core::recording_match::MatchDimensions;
    use std::collections::HashMap;
    use std::sync::Mutex;

    fn candidate(provider: &str, id: &str, score: f64) -> Candidate {
        Candidate {
            source_metadata: None,
            id: id.into(),
            provider: provider.into(),
            url: format!("https://example.test/{id}"),
            title: id.into(),
            uploader: None,
            duration_seconds: Some(200.0),
            artwork_url: None,
            chapters: None,
            formats: vec![],
            permission: "allowed".into(),
            confidence: "high".into(),
            score,
            reasons: vec![],
            soulseek_grant: None,
            search_hints: None,
            official: false,
            source: (provider == "slskd").then(|| CandidateSource::Soulseek {
                username: "peer".into(),
                filename: format!("Music\\{id}.flac"),
                size_bytes: 10,
                bitrate_kbps: None,
                search_id: None,
                batch_id: None,
                transfer_id: None,
            }),
        }
    }

    fn assessment(
        relationship: MatchRelationship,
        action: MatchAction,
        proof: ProofStrength,
        unknowns: usize,
    ) -> MatchAssessment {
        let mut dims = [Comparison::Agree; 7];
        for slot in dims.iter_mut().take(unknowns) {
            *slot = Comparison::Unknown;
        }
        MatchAssessment {
            relationship,
            action,
            alternative_kind: None,
            reasons: vec![],
            dimensions: MatchDimensions {
                title: dims[0],
                artists: dims[1],
                guests: dims[2],
                version: dims[3],
                runtime: dims[4],
                isrc: dims[5],
                work: dims[6],
            },
            proof_strength: proof,
            evidence: None,
            playback_only: false,
        }
    }

    fn exact() -> MatchAssessment {
        assessment(
            MatchRelationship::Exact,
            MatchAction::Accept,
            ProofStrength::MetadataOnly,
            0,
        )
    }

    fn rejected() -> MatchAssessment {
        assessment(
            MatchRelationship::Alternative,
            MatchAction::Reject,
            ProofStrength::MetadataOnly,
            0,
        )
    }

    #[derive(Default)]
    struct Fake {
        found: HashMap<String, Result<Vec<Candidate>, String>>,
        verdicts: HashMap<String, MatchAssessment>,
        searched: Mutex<Vec<String>>,
        inspected: Mutex<Vec<String>>,
        suggestion: Option<Candidate>,
        asked: Mutex<bool>,
        cancelled: bool,
    }

    impl SourceOps for Fake {
        fn soulseek_help<'a>(
            &'a self,
            _: &'a Track,
            _: Vec<Candidate>,
        ) -> BoxFuture<'a, Option<Candidate>> {
            *self.asked.lock().unwrap() = true;
            Box::pin(async { self.suggestion.clone() })
        }
        fn find<'a>(
            &'a self,
            _: &'a Track,
            provider: &'a str,
        ) -> BoxFuture<'a, Result<Vec<Candidate>, String>> {
            self.searched.lock().unwrap().push(provider.into());
            let result = self
                .found
                .get(provider)
                .cloned()
                .unwrap_or_else(|| Ok(vec![]));
            Box::pin(async move { result })
        }
        fn inspect<'a>(
            &'a self,
            _: &'a Track,
            candidate: &'a Candidate,
        ) -> BoxFuture<'a, Result<Candidate, String>> {
            self.inspected.lock().unwrap().push(candidate.id.clone());
            let result = candidate.clone();
            Box::pin(async move { Ok(result) })
        }
        fn assess(&self, _: &Track, candidate: &Candidate) -> Result<MatchAssessment, String> {
            self.verdicts
                .get(&candidate.id)
                .cloned()
                .ok_or_else(|| "no verdict".into())
        }
        fn cancelled(&self) -> bool {
            self.cancelled
        }
    }

    fn settings(primary: &str, fallback: bool, sources: &[&str]) -> Settings {
        Settings {
            preferred_download_source: primary.into(),
            download_fallback_enabled: fallback,
            download_fallback_sources: sources.iter().map(|s| s.to_string()).collect(),
            ..Settings::default()
        }
    }

    fn order(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn provider_order_puts_primary_first_and_dedupes_fallbacks() {
        let s = settings("slskd", true, &["monochrome", "slskd", "youtube", "bogus"]);
        assert_eq!(
            provider_order(&s, None, true),
            order(&["slskd", "monochrome", "youtube"])
        );
        // Fallback off: the primary alone.
        let s = settings("slskd", false, &["youtube"]);
        assert_eq!(provider_order(&s, None, true), order(&["slskd"]));
        // An override replaces the primary but keeps the fallbacks.
        let s = settings("slskd", true, &["youtube"]);
        assert_eq!(
            provider_order(&s, Some("soundcloud"), true),
            order(&["soundcloud", "youtube"])
        );
    }

    #[test]
    fn unavailable_bandcamp_is_never_searched_and_unknown_primary_falls_back() {
        let s = settings("bandcamp", true, &["bandcamp", "youtube"]);
        assert_eq!(provider_order(&s, None, false), order(&["youtube"]));
        assert_eq!(
            provider_order(&s, None, true),
            order(&["bandcamp", "youtube"])
        );
        let s = settings("nonsense", false, &[]);
        assert_eq!(provider_order(&s, None, true), order(&["youtube"]));
    }

    #[test]
    fn eligibility_drops_restricted_foreign_and_incomplete_soulseek_sources() {
        let mut restricted = candidate("youtube", "r", 9.0);
        restricted.permission = "restricted".into();
        let foreign = candidate("soundcloud", "f", 9.0);
        let low = candidate("youtube", "low", 1.0);
        let high = candidate("youtube", "high", 5.0);
        let kept = eligible_candidates("youtube", vec![restricted, foreign, low, high]);
        assert_eq!(
            kept.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            ["high", "low"]
        );
        let mut nameless = candidate("slskd", "n", 3.0);
        nameless.source = Some(CandidateSource::Soulseek {
            username: " ".into(),
            filename: "x.flac".into(),
            size_bytes: 1,
            bitrate_kbps: None,
            search_id: None,
            batch_id: None,
            transfer_id: None,
        });
        let mut no_source = candidate("slskd", "s", 3.0);
        no_source.source = None;
        let good = candidate("slskd", "g", 2.0);
        let kept = eligible_candidates("slskd", vec![nameless, no_source, good]);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id, "g");
    }

    #[test]
    fn ranking_prefers_match_quality_over_the_raw_score() {
        let strong = (
            candidate("youtube", "strong", 1.0),
            Some(assessment(
                MatchRelationship::Exact,
                MatchAction::Accept,
                ProofStrength::AudioFingerprint,
                0,
            )),
        );
        let loud = (
            candidate("youtube", "loud", 99.0),
            Some(assessment(
                MatchRelationship::Probable,
                MatchAction::Inspect,
                ProofStrength::MetadataOnly,
                2,
            )),
        );
        let unassessed = (candidate("youtube", "unassessed", 50.0), None);
        let ranked = rank_candidates(vec![unassessed, loud, strong]);
        assert_eq!(
            ranked.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            ["strong", "loud", "unassessed"]
        );
    }

    #[test]
    fn ranking_breaks_ties_by_unknowns_then_score_then_position() {
        let a = |unknowns| {
            Some(assessment(
                MatchRelationship::Exact,
                MatchAction::Accept,
                ProofStrength::MetadataOnly,
                unknowns,
            ))
        };
        let ranked = rank_candidates(vec![
            (candidate("youtube", "first", 5.0), a(1)),
            (candidate("youtube", "second", 5.0), a(1)),
            (candidate("youtube", "fewer-unknowns", 1.0), a(0)),
            (candidate("youtube", "higher-score", 8.0), a(1)),
        ]);
        assert_eq!(
            ranked.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            ["fewer-unknowns", "higher-score", "first", "second"]
        );
    }

    #[tokio::test]
    async fn auto_pick_takes_the_first_accepted_candidate_of_the_first_provider() {
        let mut fake = Fake::default();
        fake.found.insert(
            "youtube".into(),
            Ok(vec![
                candidate("youtube", "wrong", 9.0),
                candidate("youtube", "right", 4.0),
            ]),
        );
        fake.verdicts.insert("wrong".into(), rejected());
        fake.verdicts.insert("right".into(), exact());
        let resolution = resolve_source(
            &fake,
            &Track::default(),
            &order(&["youtube", "soundcloud"]),
            None,
            None,
            false,
        )
        .await;
        assert_eq!(resolution.candidate.unwrap().id, "right");
        // The rejected candidate was ranked below the accepted one, so the
        // fallback provider was never searched.
        assert_eq!(*fake.searched.lock().unwrap(), ["youtube"]);
    }

    #[tokio::test]
    async fn auto_pick_falls_through_to_the_next_provider_and_explains_rejections() {
        let mut fake = Fake::default();
        fake.found
            .insert("youtube".into(), Ok(vec![candidate("youtube", "bad", 9.0)]));
        fake.found.insert(
            "soundcloud".into(),
            Ok(vec![candidate("soundcloud", "good", 1.0)]),
        );
        fake.verdicts.insert("bad".into(), rejected());
        fake.verdicts.insert("good".into(), exact());
        let resolution = resolve_source(
            &fake,
            &Track::default(),
            &order(&["youtube", "soundcloud"]),
            None,
            None,
            false,
        )
        .await;
        assert_eq!(resolution.candidate.unwrap().id, "good");
        assert!(resolution
            .failures
            .iter()
            .any(|f| f.contains("youtube") && f.contains("not accepted")));
    }

    #[tokio::test]
    async fn nothing_acceptable_reports_failures_and_no_candidate() {
        let mut fake = Fake::default();
        fake.found.insert("youtube".into(), Err("offline".into()));
        let resolution = resolve_source(
            &fake,
            &Track::default(),
            &order(&["youtube", "soundcloud"]),
            None,
            None,
            false,
        )
        .await;
        assert!(resolution.candidate.is_none());
        assert!(!resolution.waiting_for_soulseek);
        assert!(resolution.failures.iter().any(|f| f == "youtube: offline"));
        assert!(resolution
            .failures
            .iter()
            .any(|f| f == "soundcloud: no suitable source found"));
    }

    #[tokio::test]
    async fn automatic_choice_only_uses_help_when_the_rules_have_no_file() {
        for ordinary in [true, false] {
            let mut fake = Fake::default();
            fake.suggestion = Some(candidate("slskd", "suggested", 0.));
            fake.found.insert(
                "slskd".into(),
                Ok(vec![
                    candidate("slskd", "normal", 1.),
                    candidate("slskd", "suggested", 0.),
                ]),
            );
            fake.verdicts
                .insert("normal".into(), if ordinary { exact() } else { rejected() });
            fake.verdicts.insert("suggested".into(), rejected());
            let result = resolve_source(
                &fake,
                &Track::default(),
                &order(&["slskd"]),
                None,
                None,
                true,
            )
            .await;
            assert_eq!(
                result.candidate.unwrap().id,
                if ordinary { "normal" } else { "suggested" }
            );
            assert_eq!(*fake.asked.lock().unwrap(), !ordinary);
        }
    }

    #[tokio::test]
    async fn accepted_fallback_precedes_soulseek_help_unless_waiting() {
        for wait in [false, true] {
            let mut fake = Fake::default();
            let peer = candidate("slskd", "suggested", 0.);
            fake.suggestion = Some(peer.clone());
            fake.found.insert("slskd".into(), Ok(vec![peer]));
            fake.verdicts.insert("suggested".into(), rejected());
            fake.found.insert(
                "youtube".into(),
                Ok(vec![candidate("youtube", "normal", 1.)]),
            );
            fake.verdicts.insert("normal".into(), exact());
            let result = resolve_source(
                &fake,
                &Track::default(),
                &order(&["slskd", "youtube"]),
                None,
                None,
                wait,
            )
            .await;
            assert_eq!(
                result.candidate.unwrap().id,
                if wait { "suggested" } else { "normal" }
            );
            assert_eq!(*fake.asked.lock().unwrap(), wait);
            assert!(!result.waiting_for_soulseek);
        }
    }

    #[tokio::test]
    async fn soulseek_without_a_source_waits_when_asked() {
        let fake = Fake::default();
        let resolution = resolve_source(
            &fake,
            &Track::default(),
            &order(&["slskd", "youtube"]),
            None,
            None,
            true,
        )
        .await;
        assert!(resolution.candidate.is_none());
        assert!(resolution.waiting_for_soulseek);
        // It stopped at Soulseek rather than falling through to YouTube.
        assert_eq!(*fake.searched.lock().unwrap(), ["slskd"]);
    }

    #[tokio::test]
    async fn soulseek_is_never_inspected_and_an_album_assignment_replaces_the_search() {
        let mut fake = Fake::default();
        fake.verdicts.insert("assigned".into(), exact());
        let resolution = resolve_source(
            &fake,
            &Track::default(),
            &order(&["slskd"]),
            None,
            Some(candidate("slskd", "assigned", 0.0)),
            false,
        )
        .await;
        assert_eq!(resolution.candidate.unwrap().id, "assigned");
        assert!(fake.searched.lock().unwrap().is_empty());
        assert!(fake.inspected.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_linked_source_is_tried_first_and_only_for_searched_providers() {
        let mut fake = Fake::default();
        fake.verdicts.insert("linked".into(), exact());
        let linked = candidate("youtube", "linked", 0.0);
        let resolution = resolve_source(
            &fake,
            &Track::default(),
            &order(&["youtube"]),
            Some(linked.clone()),
            None,
            false,
        )
        .await;
        assert_eq!(resolution.candidate.unwrap().id, "linked");
        assert!(fake.searched.lock().unwrap().is_empty());
        // A linked source of an unsearched provider is ignored.
        let resolution = resolve_source(
            &fake,
            &Track::default(),
            &order(&["soundcloud"]),
            Some(linked),
            None,
            false,
        )
        .await;
        assert!(resolution.candidate.is_none());
        assert!(fake.inspected.lock().unwrap().len() == 1);
    }

    #[tokio::test]
    async fn cancellation_stops_before_searching() {
        let fake = Fake {
            cancelled: true,
            ..Fake::default()
        };
        let resolution = resolve_source(
            &fake,
            &Track::default(),
            &order(&["youtube"]),
            None,
            None,
            false,
        )
        .await;
        assert!(resolution.candidate.is_none());
        assert!(fake.searched.lock().unwrap().is_empty());
    }

    #[test]
    fn same_album_needs_two_tracks_sharing_one_non_empty_album() {
        let album = |name: Option<&str>| Track {
            album: name.map(str::to_owned),
            ..Track::default()
        };
        assert!(same_album(&[
            album(Some("Odyssée")),
            album(Some("  odyssée! "))
        ]));
        assert!(!same_album(&[album(Some("A"))]));
        assert!(!same_album(&[album(None), album(None)]));
        assert!(!same_album(&[album(Some("A")), album(Some("B"))]));
    }
}
